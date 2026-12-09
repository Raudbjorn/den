//! Job records: what den launched, so it can recognise a Job later (Live Jobs,
//! #14). One JSON file in den's state directory, `jobs.json`: versioned,
//! size-bounded, written atomically, readable only by the user. den only ever
//! appends a record; it never deletes one. Appending holds `jobs.json.lock`, so
//! two dens launching at once can't drop each other's record.
//!
//! Format 2 (milestone 2) names a Job's [`JobSubject`] instead of a GitHub
//! Work Item. A format-1 file (milestone 1) still loads: each of its records
//! becomes a [`JobSubject::GitHub`] record. Format 3 (#39) adds a record's
//! optional `permission_mode`; a format-2 file loads as is, its records
//! without one. Format 4 (#40) adds the [`JobSubject::LandingGroup`] subject
//! of a Land Job; format-3 files load as is, having none. The next append
//! writes the whole file in the current format, keeping every earlier record.
//! Format 5 (#38) adds Linear Issue subjects alongside Landing Groups;
//! format-4 files from either branch load without losing records. Format 6
//! adds an optional `outcome` on each record; format-5 files load with no
//! outcome.
//! A file from a newer den (a format above [`JOBS_FORMAT`]) is refused as such,
//! never half-read and never overwritten: an older den can't tell what it would
//! lose. So every new [`JobSubject`] variant, and every new record field an
//! older den would drop, bumps [`JOBS_FORMAT`].

use crate::{
    domain::{
        LinearIssueId, LinearWorkflowPolicy, NextStep, RepoId, WorkItemId, facts::PullRequestRef,
    },
    files::{self, BoundedReadError},
    handoff::{PermissionMode, job_permission_mode},
    ports::JobStore,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

pub const JOBS_FILE: &str = "jobs.json";
/// The Job records file format. Keep reading the older formats. Bump it when a
/// den of this format could not read, or would drop part of, a file the new
/// den writes:
/// - a new [`JobSubject`] or [`PermissionMode`] variant (serde would fail on
///   the unknown variant, and the older den could not say the file is from a
///   newer den);
/// - a new [`JobRecord`] field an older den must not lose when it rewrites
///   the file on its next append (serde drops unknown fields);
/// - any change to the stored shape of an existing variant or field.
///
/// 1: milestone 1, a record's subject is a GitHub Work Item (`work_item`).
/// 2: a record's subject is a [`JobSubject`] (`subject`).
/// 3: a record may carry its `permission_mode` (#39), stored as
///    `"approval_required"`. A den of format 2 would read the file, ignore the
///    mode and drop it on its next append; at 3 it refuses the file instead.
///    Every append writes the current format, a coding Job's too, so once
///    this den has appended, an older den refuses the file as a newer den's.
/// 4: a record's subject may be a [`JobSubject::LandingGroup`] (#40), which
///    a den of format 3 could not decode.
/// #41 reuses the format-3 permission-mode field without changing its shape.
/// 5: adds Linear Issue subjects alongside format 4 Landing Groups (#38).
/// 6: adds an optional `outcome` ([`JobOutcome`]) to each record.
pub const JOBS_FORMAT: u32 = 6;
/// Milestone 1's format, still read and converted on load.
const JOBS_FORMAT_GITHUB_ONLY: u32 = 1;
/// Format 2: the current record without `permission_mode`, which decodes as
/// absent, so it is read as the current format is.
const JOBS_FORMAT_NO_PERMISSION_MODE: u32 = 2;
/// Format 3: the current record, with no Landing Group subject, so it is
/// read as the current format is.
const JOBS_FORMAT_NO_LANDING_GROUP: u32 = 3;
/// Format 4: Landing Groups, or Linear subjects from pre-integration #38 builds.
const JOBS_FORMAT_SEPARATE_LINEAR_SUBJECTS: u32 = 4;
/// Format 5: the current record without `outcome`, which decodes as absent.
const JOBS_FORMAT_NO_OUTCOME: u32 = 5;
/// The largest Job records file den will read or write, in bytes.
pub const MAX_JOBS_BYTES: u64 = 8 * 1024 * 1024;
/// The lock file held while a record is appended, beside the records file.
pub const JOBS_LOCK_FILE_SUFFIX: &str = ".lock";
/// The most an append waits for another den's append to finish, in seconds.
pub const JOBS_LOCK_WAIT_SECS: u64 = 10;

/// What a Job was launched for: a Work Item identity (spec 0002, "Handoff").
///
/// A GitHub Work Item, or a Landing Group (#40): the Linear Issue plus the
/// fixed list of member PRs and their head commits a Land Job covers. A
/// Linear Issue alone (#38) is also a subject. Code that asks whether a Job is
/// a Work Item's asks [`JobSubject::covers`], so a Landing Group's members are
/// recognised wherever its Linear Issue is.
///
/// Stored as `{"<name>": ...}`, the name pinned by `#[serde(rename)]` so a
/// Rust rename never changes the file. **Adding a variant bumps
/// [`JOBS_FORMAT`]**: a den of the older format then refuses the file as a
/// newer den's instead of failing on an unknown variant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum JobSubject {
    /// A GitHub Work Item: an Issue, a Pull Request, a Branch or a Run (every
    /// milestone-1 Job). Format-2 files written before the name was pinned
    /// stored the variant's own name, `"GitHub"`, which still reads.
    #[serde(rename = "github", alias = "GitHub")]
    GitHub(WorkItemId),
    /// A Linear Issue Start or Implement Job, keyed by workspace and permanent ID.
    #[serde(rename = "linear_issue")]
    LinearIssue { owner: String, issue: LinearIssueId },
    /// A Land Job's Landing Group (#40): the Linear Issue and the members it
    /// was told to land, each pinned to the head commit the user approved.
    /// Held members are not in it: the Job never touches them.
    #[serde(rename = "landing_group")]
    LandingGroup(LandingGroupSubject),
}

/// The Landing Group a Land Job covers (#40), fixed when it launched.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LandingGroupSubject {
    /// The Linear Issue (`WorkItemId::LinearIssue`: workspace + permanent ID).
    pub issue: WorkItemId,
    /// Its identifier when the Job launched (`TEAM-123`), for display only:
    /// it changes when the issue moves to another team.
    pub identifier: String,
    /// The members the Job lands, in landing order, with their approved heads.
    pub members: Vec<LandedMember>,
}

/// One member a Land Job was told to land, pinned to its head commit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LandedMember {
    pub pr: PullRequestRef,
    /// The full head commit the user approved.
    pub head: String,
}

impl LandingGroupSubject {
    /// `acme/api#1, acme/app#2`.
    pub fn members_text(&self) -> String {
        self.members
            .iter()
            .map(|m| format!("{}#{}", m.pr.repo, m.pr.number))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl JobSubject {
    /// Whether this Job is `item`'s: launched for it, or covering it (a
    /// Landing Group covers its Linear Issue and every member it lands).
    /// Repos compare case-insensitively, as on GitHub.
    pub fn covers(&self, item: &WorkItemId) -> bool {
        match self {
            Self::GitHub(own) => own.same(item),
            Self::LinearIssue { owner, issue } => own_linear_issue(owner, issue).same(item),
            Self::LandingGroup(group) => {
                group.issue.same(item)
                    || group.members.iter().any(|member| member.pr.id().same(item))
            }
        }
    }

    /// The subject of a Job launched for `item`: a Linear Issue's own
    /// variant, else the GitHub Work Item.
    pub fn of(item: &WorkItemId) -> Self {
        match item {
            WorkItemId::LinearIssue { owner, issue } => Self::LinearIssue {
                owner: owner.clone(),
                issue: issue.clone(),
            },
            other => Self::GitHub(other.clone()),
        }
    }

    /// The subject in its case-insensitive form ([`WorkItemId::folded`]), so
    /// one Job recorded under two casings is one subject.
    #[must_use]
    pub fn folded(&self) -> Self {
        match self {
            Self::GitHub(item) => Self::GitHub(item.folded()),
            Self::LinearIssue { owner, issue } => {
                Self::of(&own_linear_issue(owner, issue).folded())
            }
            Self::LandingGroup(group) => Self::LandingGroup(LandingGroupSubject {
                issue: group.issue.folded(),
                identifier: group.identifier.clone(),
                members: group
                    .members
                    .iter()
                    .map(|member| LandedMember {
                        pr: PullRequestRef::new(member.pr.repo.folded(), member.pr.number),
                        head: member.head.clone(),
                    })
                    .collect(),
            }),
        }
    }

    /// The Landing Group, for a Land Job.
    pub fn landing_group(&self) -> Option<&LandingGroupSubject> {
        match self {
            Self::GitHub(_) | Self::LinearIssue { .. } => None,
            Self::LandingGroup(group) => Some(group),
        }
    }
}

/// A Linear Issue subject as the Work Item it is.
fn own_linear_issue(owner: &str, issue: &LinearIssueId) -> WorkItemId {
    WorkItemId::LinearIssue {
        owner: owner.to_owned(),
        issue: issue.clone(),
    }
}

impl fmt::Display for JobSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub(item) => item.fmt(f),
            Self::LinearIssue { owner, issue } => own_linear_issue(owner, issue).fmt(f),
            Self::LandingGroup(group) => write!(
                f,
                "the Landing Group of {} ({})",
                group.identifier,
                group.members_text()
            ),
        }
    }
}

/// How a Job ended, derived strictly from observed facts (ADR-0013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOutcomeKind {
    Merged,
    Closed,
    NeedsHuman,
    Failed,
    Abandoned,
}

impl JobOutcomeKind {
    /// Whether the Job has ended and is no longer treated as a Live Job.
    pub fn is_ended(self) -> bool {
        !matches!(self, Self::NeedsHuman)
    }

    /// Whether this outcome is irreversible and cannot be replaced by any later
    /// observation. [`Self::NeedsHuman`] is an attention state on an active Job;
    /// [`Self::Abandoned`] marks a Job whose worktree vanished while open and
    /// can still be reconciled to [`Self::Merged`] or [`Self::Closed`] once a
    /// later survey observes the PR's final state.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Merged | Self::Closed | Self::Failed)
    }

    /// Whether a Job carrying `self` may update its recorded outcome to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::NeedsHuman => next.is_ended(),
            Self::Abandoned => matches!(next, Self::Merged | Self::Closed),
            Self::Merged | Self::Closed | Self::Failed => false,
        }
    }
}

/// A recorded Job outcome and when den observed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOutcome {
    pub kind: JobOutcomeKind,
    pub recorded_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Exact identity of a recorded [`JobRecord`], disambiguating same-named
/// sessions across different owners, worktrees, or launches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobKey {
    pub subject: JobSubject,
    pub worktree: PathBuf,
    pub launched_at: Timestamp,
    pub session: String,
}

impl JobKey {
    pub fn of(job: &JobRecord) -> Self {
        Self {
            subject: job.subject.folded(),
            worktree: job.worktree.clone(),
            launched_at: job.launched_at,
            session: job.session.clone(),
        }
    }

    pub fn matches(&self, job: &JobRecord) -> bool {
        job.session == self.session
            && job.worktree == self.worktree
            && job.launched_at == self.launched_at
            && job.subject.folded() == self.subject.folded()
    }

    /// Encodes this identity as a selector string for [`JobStore::update_outcome`].
    pub fn to_selector(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| self.session.clone())
    }

    /// Parses a selector produced by [`Self::to_selector`], or `None` for a
    /// bare session name.
    pub fn parse_selector(selector: &str) -> Option<Self> {
        selector
            .starts_with('{')
            .then(|| serde_json::from_str::<Self>(selector).ok())
            .flatten()
    }
}

fn can_update_outcome(existing: Option<&JobOutcome>, next: &JobOutcome) -> bool {
    match existing {
        None => true,
        Some(current) => current.kind.can_transition_to(next.kind),
    }
}

/// Applies `outcome` to the matching record in `jobs`.
///
/// `selector` is either an exact [`JobKey`] selector ([`JobKey::to_selector`])
/// or a bare session name. A bare session name is accepted only when every
/// matching record belongs to the same `(subject, worktree)`; when two
/// different repos or worktrees share a session name, den refuses to guess
/// (ADR-0013). Final outcomes (`Merged`, `Closed`, `Failed`) are immutable once
/// set; `NeedsHuman` may transition to any ended outcome, and `Abandoned` may
/// be reconciled to `Merged` or `Closed`.
pub fn apply_outcome(jobs: &mut [JobRecord], selector: &str, outcome: &JobOutcome) -> bool {
    let target = if let Some(key) = JobKey::parse_selector(selector) {
        jobs.iter_mut()
            .enumerate()
            .filter(|(_, r)| key.matches(r))
            .max_by_key(|(idx, r)| (r.launched_at, *idx))
            .map(|(_, r)| r)
    } else {
        let mut distinct: Option<(JobSubject, &Path)> = None;
        for record in jobs.iter().filter(|r| r.session == selector) {
            let folded = record.subject.folded();
            match &distinct {
                None => distinct = Some((folded, record.worktree.as_path())),
                Some((subject, worktree))
                    if *subject == folded && *worktree == record.worktree.as_path() => {}
                Some(_) => return false,
            }
        }
        jobs.iter_mut()
            .enumerate()
            .filter(|(_, r)| r.session == selector)
            .max_by_key(|(idx, r)| (r.launched_at, *idx))
            .map(|(_, r)| r)
    };
    let Some(target) = target else {
        return false;
    };
    if !can_update_outcome(target.outcome.as_ref(), outcome) {
        return false;
    }
    target.outcome = Some(outcome.clone());
    true
}

/// One launched Job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub subject: JobSubject,
    pub next_step: NextStep,
    /// The Repo the work goes to.
    pub target: RepoId,
    pub main_clone: PathBuf,
    pub worktree: PathBuf,
    pub branch: String,
    /// The Claude Code session name (`claude -n`).
    pub session: String,
    pub launched_at: Timestamp,
    /// The permission mode the Job was launched in (#39). Absent for coding
    /// Jobs and in older records, so the stored shape of those is unchanged.
    /// Reopening reads [`JobRecord::reopen_mode`], never this alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// Observed outcome for this Job, once inferred from facts (format 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<JobOutcome>,
}

impl JobRecord {
    /// The permission mode reopening the Job passes: the recorded one, else
    /// the mode a Job for its Next Step launches in for its Owner's Linear
    /// Workflow `policy` ([`job_permission_mode`]; the empty policy for an
    /// Owner without one).
    ///
    /// A record can lack the mode its Job ran in: a coordination Job recorded
    /// in format 2 by a build of #39 from before format 3, whose file a den
    /// from before #39 then rewrote (it ignores `permission_mode` and drops
    /// it). Format 3 stops that for new files; this fails safe for old ones,
    /// rather than reopen a coordination Job with no mode at all. A Review Job
    /// launched before #41 has no recorded mode either; in a Linear Workflow
    /// it reopens approval-required, as it would launch now.
    pub fn reopen_mode(&self, policy: &LinearWorkflowPolicy) -> Option<PermissionMode> {
        self.permission_mode
            .or_else(|| job_permission_mode(self.next_step, policy))
    }

    /// The Owner of the Work Item the Job was launched for.
    pub fn owner(&self) -> &str {
        match &self.subject {
            JobSubject::GitHub(item) => item.owner(),
            JobSubject::LinearIssue { owner, .. } => owner,
            JobSubject::LandingGroup(group) => group.issue.owner(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobStoreError {
    #[error("cannot read the Job records at {}: {detail}", path.display())]
    Read { path: PathBuf, detail: String },
    /// A format above [`JOBS_FORMAT`]: the file is from a newer den.
    #[error(
        "the Job records at {} are format {found}, written by a newer den; this den reads formats {} to {}",
        path.display(),
        JOBS_FORMAT_GITHUB_ONLY,
        JOBS_FORMAT
    )]
    Newer { path: PathBuf, found: u32 },
    /// A format no den wrote (below the oldest).
    #[error(
        "the Job records at {} are format {found}, which no den writes; this den reads formats {} to {}",
        path.display(),
        JOBS_FORMAT_GITHUB_ONLY,
        JOBS_FORMAT
    )]
    Format { path: PathBuf, found: u32 },
    #[error("cannot save the Job records at {}: {detail}", path.display())]
    Write { path: PathBuf, detail: String },
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: u32,
    jobs: Vec<JobRecord>,
}

#[derive(Deserialize)]
struct FormatOnly {
    format: u32,
}

/// A format-1 (milestone 1) file. Frozen: never change it, it is what users
/// already have on disk.
#[derive(Deserialize)]
struct GitHubOnlyEnvelope {
    jobs: Vec<GitHubOnlyRecord>,
}

/// A format-1 record: [`JobRecord`] with a GitHub Work Item as its subject.
#[derive(Deserialize)]
struct GitHubOnlyRecord {
    work_item: WorkItemId,
    next_step: NextStep,
    target: RepoId,
    main_clone: PathBuf,
    worktree: PathBuf,
    branch: String,
    session: String,
    launched_at: Timestamp,
}

impl From<GitHubOnlyRecord> for JobRecord {
    fn from(old: GitHubOnlyRecord) -> Self {
        Self {
            subject: JobSubject::GitHub(old.work_item),
            next_step: old.next_step,
            target: old.target,
            main_clone: old.main_clone,
            worktree: old.worktree,
            branch: old.branch,
            session: old.session,
            launched_at: old.launched_at,
            permission_mode: None,
            outcome: None,
        }
    }
}

/// The real store: `<state_dir>/jobs.json`.
#[derive(Debug, Clone)]
pub struct FileJobStore {
    path: PathBuf,
}

impl FileJobStore {
    pub fn in_state_dir(state_dir: &Path) -> Self {
        Self::new(state_dir.join(JOBS_FILE))
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `jobs.json.lock` beside `jobs.json`.
    fn lock_path(&self) -> PathBuf {
        let mut path = self.path.clone().into_os_string();
        path.push(JOBS_LOCK_FILE_SUFFIX);
        PathBuf::from(path)
    }

    fn read_error(&self, detail: impl ToString) -> JobStoreError {
        JobStoreError::Read {
            path: self.path.clone(),
            detail: detail.to_string(),
        }
    }

    fn write_error(&self, detail: impl ToString) -> JobStoreError {
        JobStoreError::Write {
            path: self.path.clone(),
            detail: detail.to_string(),
        }
    }

    fn write_jobs(&self, jobs: Vec<JobRecord>) -> Result<(), JobStoreError> {
        let envelope = Envelope {
            format: JOBS_FORMAT,
            jobs,
        };
        // Indented for a reader while it fits; compact when only that fits. A
        // file milestone 1 wrote (indented, format 1) grows when its records
        // are indented one level deeper as format 2, so near the bound only
        // the compact form keeps the append from being refused.
        let pretty = serde_json::to_vec_pretty(&envelope).map_err(|e| self.write_error(e))?;
        let body = if pretty.len() as u64 > MAX_JOBS_BYTES {
            serde_json::to_vec(&envelope).map_err(|e| self.write_error(e))?
        } else {
            pretty
        };
        if body.len() as u64 > MAX_JOBS_BYTES {
            return Err(self.write_error(format!(
                "adding this Job would exceed the {MAX_JOBS_BYTES}-byte records limit; existing records were kept"
            )));
        }
        files::write_atomically(&self.path, &body).map_err(|e| self.write_error(e))
    }

    /// Records `outcome` on the exact Job identified by `key`.
    pub fn update_outcome_for(
        &self,
        key: &JobKey,
        outcome: &JobOutcome,
    ) -> Result<bool, JobStoreError> {
        self.update_outcome(&key.to_selector(), outcome)
    }
}

impl JobStore for FileJobStore {
    fn load(&self) -> Result<Vec<JobRecord>, JobStoreError> {
        let bytes = match files::read_bounded(&self.path, MAX_JOBS_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(Vec::new()),
            Err(BoundedReadError::Io(e)) => return Err(self.read_error(e)),
            Err(e @ BoundedReadError::TooLarge { .. }) => return Err(self.read_error(e)),
        };
        let format = serde_json::from_slice::<FormatOnly>(&bytes)
            .map_err(|e| self.read_error(e))?
            .format;
        match format {
            JOBS_FORMAT
            | JOBS_FORMAT_NO_OUTCOME
            | JOBS_FORMAT_SEPARATE_LINEAR_SUBJECTS
            | JOBS_FORMAT_NO_LANDING_GROUP
            | JOBS_FORMAT_NO_PERMISSION_MODE => serde_json::from_slice::<Envelope>(&bytes)
                .map(|e| e.jobs)
                .map_err(|e| self.read_error(e)),
            JOBS_FORMAT_GITHUB_ONLY => serde_json::from_slice::<GitHubOnlyEnvelope>(&bytes)
                .map(|e| e.jobs.into_iter().map(JobRecord::from).collect())
                .map_err(|e| self.read_error(e)),
            found if found > JOBS_FORMAT => Err(JobStoreError::Newer {
                path: self.path.clone(),
                found,
            }),
            found => Err(JobStoreError::Format {
                path: self.path.clone(),
                found,
            }),
        }
    }

    /// Appends `job`. Refuses (rather than overwrite) when the existing file
    /// can't be read, so a record is never lost to a bad read.
    /// The load and the replace happen under one lock, so a concurrent append
    /// by another den is never overwritten.
    fn record(&self, job: &JobRecord) -> Result<(), JobStoreError> {
        if let Some(dir) = self.path.parent() {
            files::ensure_private_dir(dir).map_err(|e| self.write_error(e))?;
        }
        let _lock =
            files::lock_exclusive(&self.lock_path(), Duration::from_secs(JOBS_LOCK_WAIT_SECS))
                .map_err(|e| self.write_error(e))?;
        let mut jobs = self.load()?;
        jobs.push(job.clone());
        self.write_jobs(jobs)
    }

    fn update_outcome(&self, session: &str, outcome: &JobOutcome) -> Result<bool, JobStoreError> {
        if let Some(dir) = self.path.parent() {
            files::ensure_private_dir(dir).map_err(|e| self.write_error(e))?;
        }
        let _lock =
            files::lock_exclusive(&self.lock_path(), Duration::from_secs(JOBS_LOCK_WAIT_SECS))
                .map_err(|e| self.write_error(e))?;
        let mut jobs = self.load()?;
        if !apply_outcome(&mut jobs, session, outcome) {
            return Ok(false);
        }
        self.write_jobs(jobs)?;
        Ok(true)
    }
}
