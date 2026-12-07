//! Fake ports for seam-2 tests, and a scripted GraphQL transport for the GitHub
//! adapter tests. `FakeWorkspace` behaves like git just enough for the launch
//! executor (fetch fills tracking refs, adding a worktree makes its path exist);
//! `FakeLauncher` and `FakeJobs` record what they were asked to do.

use den::{
    cache::{CacheError, CachedObservation},
    domain::facts::LinearState,
    domain::{Observation, Source, SourceKind, SourceState, UpstreamTargets},
    github::graphql::{GraphQl, GraphQlRequest, GraphQlResponse, TransportError},
    handoff::{
        PathState, RegisteredWorktree, Remote, WindowCommand, WindowMode, Writability,
        workflows::{ClaudeDir, PluginDir, PluginsRead, installed_plugins_file},
    },
    jobs::{JobOutcome, JobRecord, JobStoreError},
    linear::{HttpReply, LinearRequest, LinearTransport, TransportError as LinearTransportError},
    ports::{
        Clock, GitHubSource, JobStore, KittyWindow, LaunchError, Launcher, LinearIssueRead,
        LinearIssueRequest, LinearSource, LinearSurvey, LinearSurveyRequest, LinearWriteOutcome,
        LinearWriter, MemberStatesRead, MemberStatesRequest, ObservationCache, Ports,
        SurveyFailure, SurveyRequest, TerminalControl, UpstreamStore, Workspace, WorkspaceError,
        WorktreeAdd, WorktreeStart,
    },
    upstreams::UpstreamStoreError,
};
use jiff::Timestamp;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

type SurveyOutcome = Result<Observation, SurveyFailure>;

/// Answers surveys, and reads of Landing Group members' states (#37), from
/// queues, and records every request.
#[derive(Default)]
pub struct FakeGitHub {
    answers: Mutex<VecDeque<SurveyOutcome>>,
    requests: Mutex<Vec<SurveyRequest>>,
    member_answers: Mutex<VecDeque<MemberStatesRead>>,
    member_requests: Mutex<Vec<MemberStatesRequest>>,
}

impl FakeGitHub {
    pub fn answering(answers: impl IntoIterator<Item = SurveyOutcome>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Self::default()
        }
    }

    pub fn push_member_states(&self, answer: MemberStatesRead) {
        self.member_answers.lock().expect("lock").push_back(answer);
    }

    pub fn member_requests(&self) -> Vec<MemberStatesRequest> {
        self.member_requests.lock().expect("lock").clone()
    }

    pub fn push_answer(&self, answer: SurveyOutcome) {
        self.answers.lock().expect("lock").push_back(answer);
    }

    pub fn requests(&self) -> Vec<SurveyRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl GitHubSource for FakeGitHub {
    fn survey(&self, request: &SurveyRequest) -> SurveyOutcome {
        self.requests.lock().expect("lock").push(request.clone());
        self.answers
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| {
                Err(SurveyFailure::Interrupted {
                    detail: "the fake GitHub source has no more answers".to_owned(),
                })
            })
    }

    /// The next queued answer; without one, every Owner asked about failed.
    fn member_states(&self, request: &MemberStatesRequest) -> MemberStatesRead {
        self.member_requests
            .lock()
            .expect("lock")
            .push(request.clone());
        let mut read = self
            .member_answers
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| {
                let mut read = MemberStatesRead::default();
                for pr in &request.pull_requests {
                    read.coverage.record(
                        Source::Owner {
                            owner: pr.repo.owner.clone(),
                            kind: SourceKind::MemberStates,
                        },
                        SourceState::Failed {
                            error: "the fake GitHub source has no member states to give".to_owned(),
                        },
                    );
                }
                read
            });
        // Like the real source unbounded: every member asked was sent,
        // unless the scripted answer says which were.
        if read.asked.is_empty() {
            read.asked.clone_from(&request.pull_requests);
        }
        read
    }
}

/// Answers Linear surveys from a queue (an empty survey once it runs out),
/// and re-reads of one Linear Issue (#38) from another (a failure once it
/// runs out), and records every request.
#[derive(Default)]
pub struct FakeLinear {
    answers: Mutex<VecDeque<LinearSurvey>>,
    requests: Mutex<Vec<LinearSurveyRequest>>,
    rereads: Mutex<VecDeque<LinearIssueRead>>,
    reread_requests: Mutex<Vec<LinearIssueRequest>>,
}

impl FakeLinear {
    pub fn push_answer(&self, answer: LinearSurvey) {
        self.answers.lock().expect("lock").push_back(answer);
    }

    pub fn requests(&self) -> Vec<LinearSurveyRequest> {
        self.requests.lock().expect("lock").clone()
    }

    /// Queues the next re-read's answer.
    pub fn push_reread(&self, read: LinearIssueRead) {
        self.rereads.lock().expect("lock").push_back(read);
    }

    /// Every re-read asked for, in order.
    pub fn reread_requests(&self) -> Vec<LinearIssueRequest> {
        self.reread_requests.lock().expect("lock").clone()
    }
}

impl LinearSource for FakeLinear {
    fn survey(&self, request: &LinearSurveyRequest) -> LinearSurvey {
        self.requests.lock().expect("lock").push(request.clone());
        self.answers
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_default()
    }

    fn read_issue(&self, request: &LinearIssueRequest) -> LinearIssueRead {
        self.reread_requests
            .lock()
            .expect("lock")
            .push(request.clone());
        self.rereads
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| LinearIssueRead::Failed {
                error: "no re-read scripted".to_owned(),
            })
    }
}

/// One write the fake Linear writer was asked to make (#38).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinearWriteCall {
    AssignToViewer { issue: String },
    MoveState { issue: String, state: LinearState },
}

/// Answers the two Linear writes from a queue (failed once it runs out) and
/// records every one asked for. Never touches Linear.
#[derive(Default)]
pub struct FakeLinearWriter {
    outcomes: Mutex<VecDeque<LinearWriteOutcome>>,
    calls: Mutex<Vec<LinearWriteCall>>,
}

impl FakeLinearWriter {
    /// Queues the next write's outcome, whichever write it is.
    pub fn push_outcome(&self, outcome: LinearWriteOutcome) {
        self.outcomes.lock().expect("lock").push_back(outcome);
    }

    /// Every write asked for, in order.
    pub fn calls(&self) -> Vec<LinearWriteCall> {
        self.calls.lock().expect("lock").clone()
    }

    fn answer(&self, call: LinearWriteCall) -> LinearWriteOutcome {
        self.calls.lock().expect("lock").push(call);
        self.outcomes
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| LinearWriteOutcome::Failed {
                error: "no outcome scripted".to_owned(),
            })
    }
}

impl LinearWriter for FakeLinearWriter {
    fn assign_to_viewer(&self, request: &LinearIssueRequest) -> LinearWriteOutcome {
        self.answer(LinearWriteCall::AssignToViewer {
            issue: request.issue.id.clone(),
        })
    }

    fn move_state(&self, request: &LinearIssueRequest, state: &LinearState) -> LinearWriteOutcome {
        self.answer(LinearWriteCall::MoveState {
            issue: request.issue.id.clone(),
            state: state.clone(),
        })
    }
}

type LinearScript = dyn Fn(&LinearRequest) -> Result<HttpReply, LinearTransportError> + Send + Sync;

/// A Linear transport answering from a closure, recording every request.
/// Shared (`Arc`) so a test can keep it after handing it to the source.
pub struct ScriptedLinear {
    script: Box<LinearScript>,
    requests: Mutex<Vec<LinearRequest>>,
}

impl ScriptedLinear {
    pub fn new(
        script: impl Fn(&LinearRequest) -> Result<HttpReply, LinearTransportError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            script: Box::new(script),
            requests: Mutex::default(),
        }
    }

    pub fn requests(&self) -> Vec<LinearRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl LinearTransport for ScriptedLinear {
    fn post(&self, request: &LinearRequest) -> Result<HttpReply, LinearTransportError> {
        self.requests.lock().expect("lock").push(request.clone());
        (self.script)(request)
    }
}

/// Lets an `Arc<ScriptedLinear>` be handed out as a boxed transport.
pub struct SharedLinear(pub Arc<ScriptedLinear>);

impl LinearTransport for SharedLinear {
    fn post(&self, request: &LinearRequest) -> Result<HttpReply, LinearTransportError> {
        self.0.post(request)
    }
}

/// One fake clone: its remotes, local refs (`refs/heads/…`, `refs/remotes/…`),
/// and what its remotes' branches point at right now.
#[derive(Debug, Clone, Default)]
pub struct FakeClone {
    pub remotes: Vec<Remote>,
    pub refs: BTreeMap<String, String>,
    /// `(remote, branch)` → commit, as `git ls-remote` would answer.
    pub remote_heads: BTreeMap<(String, String), String>,
    pub not_writable: bool,
    /// Worktrees registered for the clone (besides its own checkout).
    pub worktrees: Vec<RegisteredWorktree>,
}

/// What the Workspace was asked to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceCall {
    Fetch {
        clone: PathBuf,
        remote: String,
        refspec: String,
    },
    AddWorktree {
        clone: PathBuf,
        add: WorktreeAdd,
    },
    Clone {
        url: String,
        remote: String,
        into: PathBuf,
    },
}

#[derive(Default)]
struct WorkspaceState {
    clones: BTreeMap<PathBuf, FakeClone>,
    /// Other paths that exist (worktrees added, folders in the way).
    existing: BTreeSet<PathBuf>,
    /// Operation name ("fetch", "add_worktree", "ls-remote", "clone") → error.
    failures: BTreeMap<String, String>,
    /// Paths den can't inspect, with the error.
    unknown: BTreeMap<PathBuf, String>,
    /// Folders (not clones) den may not write in.
    unwritable: BTreeSet<PathBuf>,
    /// Repos reachable by URL (not cloned): URL → branch → commit.
    hosted: BTreeMap<String, BTreeMap<String, String>>,
    /// Claude directories (#41): path → what defines slash commands there.
    /// Any other directory reads as empty.
    claude_dirs: BTreeMap<PathBuf, ClaudeDir>,
    /// The installed plugins (#41); `None`: none installed, the list read.
    plugins: Option<PluginsRead>,
    /// The user's processes' command lines (#80), or why they can't be
    /// read; `None`: not scripted, read as unreadable, so a test that
    /// doesn't care sees the plain Live Job glyph.
    processes: Option<Result<Vec<Vec<String>>, String>>,
    calls: Vec<WorkspaceCall>,
}

/// An in-memory workspace.
#[derive(Default)]
pub struct FakeWorkspace {
    state: Mutex<WorkspaceState>,
}

impl FakeWorkspace {
    /// The user's local processes (#80), each a command line, program first.
    pub fn set_processes(&self, processes: &[&[&str]]) {
        self.state.lock().expect("lock").processes = Some(Ok(processes
            .iter()
            .map(|argv| argv.iter().map(|w| (*w).to_owned()).collect())
            .collect()));
    }

    /// The process list can't be read (#80), and why.
    pub fn processes_unreadable(&self, why: &str) {
        self.state.lock().expect("lock").processes = Some(Err(why.to_owned()));
    }

    /// Changes the Claude directory `dir` (#41), empty to begin with.
    pub fn with_claude_dir(&self, dir: &str, change: impl FnOnce(&mut ClaudeDir)) {
        let mut state = self.state.lock().expect("lock");
        let entry = state
            .claude_dirs
            .entry(PathBuf::from(dir))
            .or_insert_with(|| ClaudeDir::empty(PathBuf::from(dir)));
        change(entry);
    }

    /// Adds `commands/<relative>` to the Claude directory `dir`.
    pub fn add_claude_command(&self, dir: &str, relative: &str) {
        self.with_claude_dir(dir, |d| {
            d.commands
                .as_mut()
                .expect("readable commands")
                .push(PathBuf::from(relative));
        });
    }

    /// Adds the skill folder `skills/<name>` (with its SKILL.md) to `dir`.
    pub fn add_claude_skill(&self, dir: &str, name: &str) {
        self.with_claude_dir(dir, |d| {
            d.skills
                .as_mut()
                .expect("readable skills")
                .push(name.to_owned());
        });
    }

    /// Installs plugin `name` at `path` with these `commands/` files and
    /// `skills/` folders (relative paths), listed in `claude_dir`'s
    /// `installed_plugins.json`.
    pub fn add_plugin(
        &self,
        claude_dir: &str,
        name: &str,
        path: &str,
        commands: &[&str],
        skills: &[&str],
    ) {
        let mut state = self.state.lock().expect("lock");
        let plugin = PluginDir {
            name: name.to_owned(),
            path: PathBuf::from(path),
            commands: Ok(commands.iter().map(PathBuf::from).collect()),
            skills: Ok(skills.iter().map(PathBuf::from).collect()),
        };
        match &mut state.plugins {
            Some(PluginsRead::Read { plugins, .. }) => plugins.push(plugin),
            _ => {
                state.plugins = Some(PluginsRead::Read {
                    file: installed_plugins_file(Path::new(claude_dir)),
                    plugins: vec![plugin],
                });
            }
        }
    }

    /// The installed plugins' list can't be used: `why`.
    pub fn plugins_not_checked(&self, why: &str) {
        self.state.lock().expect("lock").plugins = Some(PluginsRead::NotChecked(why.to_owned()));
    }

    /// Adds a clone at `path` with `(name, url)` remotes.
    pub fn add_clone(&self, path: &str, remotes: &[(&str, &str)]) {
        let clone = FakeClone {
            remotes: remotes
                .iter()
                .map(|(name, url)| Remote {
                    name: (*name).to_owned(),
                    url: (*url).to_owned(),
                })
                .collect(),
            ..FakeClone::default()
        };
        self.state
            .lock()
            .expect("lock")
            .clones
            .insert(path.into(), clone);
    }

    fn with_clone(&self, path: &str, change: impl FnOnce(&mut FakeClone)) {
        let mut state = self.state.lock().expect("lock");
        change(
            state
                .clones
                .get_mut(Path::new(path))
                .expect("a fake clone at that path"),
        );
    }

    /// The Repo at `url` (reachable, not cloned) has `branch` at `commit`.
    pub fn host(&self, url: &str, branch: &str, commit: &str) {
        self.state
            .lock()
            .expect("lock")
            .hosted
            .entry(url.to_owned())
            .or_default()
            .insert(branch.to_owned(), commit.to_owned());
    }

    /// The hosted Repo at `url` has PR `number` whose head is at `commit`
    /// (`refs/pull/<number>/head`); a clone of it can fetch that ref.
    pub fn host_pull_head(&self, url: &str, number: u64, commit: &str) {
        self.state
            .lock()
            .expect("lock")
            .hosted
            .entry(url.to_owned())
            .or_default()
            .insert(pull_ref(number), commit.to_owned());
    }

    /// `branch` on `remote` points at `commit` (what `ls-remote` answers and `fetch` brings).
    pub fn set_remote_head(&self, clone: &str, remote: &str, branch: &str, commit: &str) {
        self.with_clone(clone, |c| {
            c.remote_heads
                .insert((remote.to_owned(), branch.to_owned()), commit.to_owned());
        });
    }

    /// PR `number`'s ref (`refs/pull/<n>/head`) on `remote` points at `commit`.
    pub fn set_remote_pull_head(&self, clone: &str, remote: &str, number: u64, commit: &str) {
        self.with_clone(clone, |c| {
            c.remote_heads
                .insert((remote.to_owned(), pull_ref(number)), commit.to_owned());
        });
    }

    /// A local branch `branch` at `commit`.
    pub fn set_local_branch(&self, clone: &str, branch: &str, commit: &str) {
        self.with_clone(clone, |c| {
            c.refs
                .insert(format!("refs/heads/{branch}"), commit.to_owned());
        });
    }

    /// `branch` is checked out in a worktree at `path` (registered with git).
    pub fn register_worktree(&self, clone: &str, path: &str, branch: Option<&str>) {
        self.with_clone(clone, |c| {
            c.worktrees.push(RegisteredWorktree {
                path: path.into(),
                branch: branch.map(str::to_owned),
                locked: false,
                prunable: false,
            });
        });
    }

    /// Removes a previously registered worktree from `clone`'s listing (as `git worktree remove` does).
    pub fn unregister_worktree(&self, clone: &str, path: &str) {
        self.with_clone(clone, |c| {
            c.worktrees.retain(|w| w.path != Path::new(path));
        });
    }

    /// Marks the registered worktree at `path` locked and/or prunable.
    pub fn flag_worktree(&self, clone: &str, path: &str, locked: bool, prunable: bool) {
        self.with_clone(clone, |c| {
            let worktree = c
                .worktrees
                .iter_mut()
                .find(|w| w.path == Path::new(path))
                .expect("a registered worktree at that path");
            worktree.locked = locked;
            worktree.prunable = prunable;
        });
    }

    /// Something at `path` is gone (a folder removed by hand).
    pub fn remove_existing(&self, path: &str) {
        self.state
            .lock()
            .expect("lock")
            .existing
            .remove(Path::new(path));
    }

    pub fn make_unwritable(&self, clone: &str) {
        self.with_clone(clone, |c| c.not_writable = true);
    }

    /// den can't inspect `path`.
    pub fn make_unknown(&self, path: &str, error: &str) {
        self.state
            .lock()
            .expect("lock")
            .unknown
            .insert(path.into(), error.to_owned());
    }

    /// A folder (not a clone) at `path` that den may not write in.
    pub fn add_unwritable_folder(&self, path: &str) {
        let mut state = self.state.lock().expect("lock");
        state.existing.insert(path.into());
        state.unwritable.insert(path.into());
    }

    /// Something already exists at `path`.
    pub fn add_existing(&self, path: &str) {
        self.state
            .lock()
            .expect("lock")
            .existing
            .insert(path.into());
    }

    /// The next `operation` ("fetch", "add_worktree", "ls-remote",
    /// "worktree-list") fails.
    pub fn fail(&self, operation: &str, error: &str) {
        self.state
            .lock()
            .expect("lock")
            .failures
            .insert(operation.to_owned(), error.to_owned());
    }

    /// Every change the Workspace was asked for, in order.
    pub fn calls(&self) -> Vec<WorkspaceCall> {
        self.state.lock().expect("lock").calls.clone()
    }

    fn failure(state: &WorkspaceState, operation: &str) -> Result<(), WorkspaceError> {
        match state.failures.get(operation) {
            Some(detail) => Err(WorkspaceError {
                operation: operation.to_owned(),
                detail: detail.clone(),
            }),
            None => Ok(()),
        }
    }
}

fn no_clone(path: &Path) -> WorkspaceError {
    WorkspaceError {
        operation: format!("open {}", path.display()),
        detail: "not a git repository".to_owned(),
    }
}

impl Workspace for FakeWorkspace {
    /// A directory in a registered clone reads as that clone, with its
    /// remotes; anywhere else is no work tree.
    fn repo_at(&self, dir: &Path) -> Result<den::start::GitDir, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Ok(state
            .clones
            .iter()
            .find(|(clone, _)| dir.starts_with(clone))
            .map_or(den::start::GitDir::NotAWorkTree, |(clone, c)| {
                den::start::GitDir::WorkTree {
                    main_clone: clone.clone(),
                    remotes: c.remotes.clone(),
                }
            }))
    }

    fn find_clones(&self, root: &Path) -> Result<Vec<PathBuf>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Ok(state
            .clones
            .keys()
            .filter(|p| p.starts_with(root))
            .cloned()
            .collect())
    }

    fn remotes(&self, clone: &Path) -> Result<Vec<Remote>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        state
            .clones
            .get(clone)
            .map(|c| c.remotes.clone())
            .ok_or_else(|| no_clone(clone))
    }

    fn path_state(&self, path: &Path) -> PathState {
        let state = self.state.lock().expect("lock");
        if let Some(error) = state.unknown.get(path) {
            return PathState::Unknown(error.clone());
        }
        // Folders holding a clone or an existing path exist too.
        let holds_something = state
            .clones
            .keys()
            .chain(state.existing.iter())
            .any(|p| p.starts_with(path));
        match state.clones.get(path) {
            Some(clone) => PathState::Exists {
                writable: if clone.not_writable {
                    Writability::NotWritable
                } else {
                    Writability::Writable
                },
            },
            None if state.existing.contains(path) || holds_something => PathState::Exists {
                writable: if state.unwritable.contains(path) {
                    Writability::NotWritable
                } else {
                    Writability::Writable
                },
            },
            None => PathState::Missing,
        }
    }

    fn resolve(&self, clone: &Path, reference: &str) -> Result<Option<String>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        let clone = state.clones.get(clone).ok_or_else(|| no_clone(clone))?;
        Ok(clone.refs.get(reference).cloned())
    }

    fn remote_branch_head(
        &self,
        clone: &Path,
        remote: &str,
        branch: &str,
    ) -> Result<Option<String>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Self::failure(&state, "ls-remote")?;
        let clone = state.clones.get(clone).ok_or_else(|| no_clone(clone))?;
        Ok(clone
            .remote_heads
            .get(&(remote.to_owned(), branch.to_owned()))
            .cloned())
    }

    fn remote_pull_head(
        &self,
        clone: &Path,
        remote: &str,
        number: u64,
    ) -> Result<Option<String>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Self::failure(&state, "ls-remote")?;
        let clone = state.clones.get(clone).ok_or_else(|| no_clone(clone))?;
        Ok(clone
            .remote_heads
            .get(&(remote.to_owned(), pull_ref(number)))
            .cloned())
    }

    fn check_tracking(&self, _: &Path, _: &str, _: &str, _: &str) -> Result<(), WorkspaceError> {
        Self::failure(&self.state.lock().expect("lock"), "check_tracking")
    }

    /// Like `git worktree list`: the clone's own checkout first.
    fn worktrees(&self, clone: &Path) -> Result<Vec<RegisteredWorktree>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Self::failure(&state, "worktree-list")?;
        let fake = state.clones.get(clone).ok_or_else(|| no_clone(clone))?;
        let own = RegisteredWorktree {
            path: clone.to_owned(),
            branch: None,
            locked: false,
            prunable: false,
        };
        Ok(std::iter::once(own)
            .chain(fake.worktrees.iter().cloned())
            .collect())
    }

    fn fetch(&self, clone: &Path, remote: &str, refspec: &str) -> Result<(), WorkspaceError> {
        let mut state = self.state.lock().expect("lock");
        state.calls.push(WorkspaceCall::Fetch {
            clone: clone.to_owned(),
            remote: remote.to_owned(),
            refspec: refspec.to_owned(),
        });
        Self::failure(&state, "fetch")?;
        let fake = state.clones.get_mut(clone).ok_or_else(|| no_clone(clone))?;
        // `+refs/heads/<b>:refs/remotes/<r>/<b>`, or a PR ref
        // `+refs/pull/<n>/head:refs/den/pull/<r>/<n>` (kept whole as the key).
        let (source, destination) = refspec
            .trim_start_matches('+')
            .split_once(':')
            .expect("an explicit refspec");
        let branch = source.trim_start_matches("refs/heads/");
        if let Some(commit) = fake
            .remote_heads
            .get(&(remote.to_owned(), branch.to_owned()))
            .cloned()
        {
            fake.refs.insert(destination.to_owned(), commit);
        }
        Ok(())
    }

    fn add_worktree(&self, clone: &Path, add: &WorktreeAdd) -> Result<(), WorkspaceError> {
        let mut state = self.state.lock().expect("lock");
        state.calls.push(WorkspaceCall::AddWorktree {
            clone: clone.to_owned(),
            add: add.clone(),
        });
        Self::failure(&state, "add_worktree")?;
        let fake = state.clones.get_mut(clone).ok_or_else(|| no_clone(clone))?;
        if let WorktreeStart::NewBranchTracking { start, .. }
        | WorktreeStart::ClonedBranchTracking { start, .. }
        | WorktreeStart::NewBranch { start } = &add.start
        {
            let commit = fake.refs.get(start).cloned().expect("the start ref exists");
            fake.refs
                .insert(format!("refs/heads/{}", add.branch), commit);
        }
        fake.worktrees.push(RegisteredWorktree {
            path: add.path.clone(),
            branch: Some(add.branch.clone()),
            locked: false,
            prunable: false,
        });
        state.existing.insert(add.path.clone());
        Ok(())
    }

    fn url_branch_head(&self, url: &str, branch: &str) -> Result<Option<String>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Self::failure(&state, "ls-remote")?;
        let hosted = state.hosted.get(url).ok_or_else(|| WorkspaceError {
            operation: format!("ask {url} for {branch}"),
            detail: "repository not found".to_owned(),
        })?;
        Ok(hosted.get(branch).cloned())
    }

    fn url_pull_head(&self, url: &str, number: u64) -> Result<Option<String>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        Self::failure(&state, "ls-remote")?;
        let hosted = state.hosted.get(url).ok_or_else(|| WorkspaceError {
            operation: format!("ask {url} for PR {number}'s head"),
            detail: "repository not found".to_owned(),
        })?;
        Ok(hosted.get(&pull_ref(number)).cloned())
    }

    /// Makes a clone at `into` whose remote `remote` is `url`, with the
    /// hosted Repo's branches as remote-tracking refs.
    fn clone_repo(&self, url: &str, remote: &str, into: &Path) -> Result<(), WorkspaceError> {
        let mut state = self.state.lock().expect("lock");
        state.calls.push(WorkspaceCall::Clone {
            url: url.to_owned(),
            remote: remote.to_owned(),
            into: into.to_owned(),
        });
        Self::failure(&state, "clone")?;
        if state.clones.contains_key(into) || state.existing.contains(into) {
            return Err(WorkspaceError {
                operation: format!("clone into {}", into.display()),
                detail: "something already exists there".to_owned(),
            });
        }
        let branches = state.hosted.get(url).cloned().unwrap_or_default();
        let clone = FakeClone {
            remotes: vec![Remote {
                name: remote.to_owned(),
                url: url.to_owned(),
            }],
            refs: branches
                .iter()
                .filter(|(b, _)| !b.starts_with("refs/"))
                .map(|(b, c)| (format!("refs/remotes/{remote}/{b}"), c.clone()))
                .collect(),
            remote_heads: branches
                .iter()
                .map(|(b, c)| ((remote.to_owned(), b.clone()), c.clone()))
                .collect(),
            ..FakeClone::default()
        };
        state.clones.insert(into.to_owned(), clone);
        Ok(())
    }

    fn claude_dir(&self, dir: &Path) -> ClaudeDir {
        let state = self.state.lock().expect("lock");
        state
            .claude_dirs
            .get(dir)
            .cloned()
            .unwrap_or_else(|| ClaudeDir::empty(dir.to_path_buf()))
    }

    fn installed_plugins(&self, claude_dir: &Path) -> PluginsRead {
        let state = self.state.lock().expect("lock");
        state.plugins.clone().unwrap_or_else(|| PluginsRead::Read {
            file: installed_plugins_file(claude_dir),
            plugins: Vec::new(),
        })
    }

    fn user_processes(&self) -> Result<Vec<Vec<String>>, WorkspaceError> {
        let state = self.state.lock().expect("lock");
        state
            .processes
            .clone()
            .unwrap_or_else(|| Err("not scripted".to_owned()))
            .map_err(|detail| WorkspaceError {
                operation: "read local processes".to_owned(),
                detail,
            })
    }
}

/// A launcher that records what it would open or copy.
pub struct FakeLauncher {
    mode: Mutex<WindowMode>,
    claude: Mutex<bool>,
    windows: Mutex<Vec<WindowCommand>>,
    clipboard: Mutex<Vec<String>>,
    window_error: Mutex<Option<String>>,
}

impl Default for FakeLauncher {
    /// In kitty, with Claude Code on PATH.
    fn default() -> Self {
        Self {
            mode: Mutex::new(WindowMode::Kitty),
            claude: Mutex::new(true),
            windows: Mutex::default(),
            clipboard: Mutex::default(),
            window_error: Mutex::default(),
        }
    }
}

impl FakeLauncher {
    pub fn outside_kitty(&self) {
        *self.mode.lock().expect("lock") = WindowMode::Clipboard {
            why: "den is not running in kitty".to_owned(),
        };
    }

    pub fn without_claude(&self) {
        *self.claude.lock().expect("lock") = false;
    }

    pub fn fail_window(&self, error: &str) {
        *self.window_error.lock().expect("lock") = Some(error.to_owned());
    }

    pub fn windows(&self) -> Vec<WindowCommand> {
        self.windows.lock().expect("lock").clone()
    }

    pub fn clipboard(&self) -> Vec<String> {
        self.clipboard.lock().expect("lock").clone()
    }
}

impl Launcher for FakeLauncher {
    fn window_mode(&self) -> WindowMode {
        self.mode.lock().expect("lock").clone()
    }

    fn claude_available(&self) -> bool {
        *self.claude.lock().expect("lock")
    }

    fn open_window(&self, window: &WindowCommand) -> Result<(), LaunchError> {
        if let Some(detail) = self.window_error.lock().expect("lock").clone() {
            return Err(LaunchError {
                operation: "open a kitty window".to_owned(),
                detail,
            });
        }
        self.windows.lock().expect("lock").push(window.clone());
        Ok(())
    }

    fn copy_to_clipboard(&self, text: &str) -> Result<(), LaunchError> {
        self.clipboard.lock().expect("lock").push(text.to_owned());
        Ok(())
    }
}

/// In-memory Kitty remote-control double recording focus, send-text and close
/// calls and failing closed on stale or missing window ids.
#[derive(Default)]
pub struct FakeTerminalControl {
    windows: Mutex<Vec<KittyWindow>>,
    window_text: Mutex<BTreeMap<String, String>>,
    list_error: Mutex<Option<String>>,
    focused: Mutex<Vec<String>>,
    sent_text: Mutex<Vec<(String, String)>>,
    closed: Mutex<Vec<String>>,
}

impl FakeTerminalControl {
    pub fn with_windows(windows: Vec<KittyWindow>) -> Self {
        Self {
            windows: Mutex::new(windows),
            ..Self::default()
        }
    }

    pub fn set_windows(&self, windows: Vec<KittyWindow>) {
        *self.windows.lock().unwrap_or_else(|e| e.into_inner()) = windows;
    }

    pub fn set_window_text(&self, win_id: &str, text: &str) {
        self.window_text
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(win_id.to_owned(), text.to_owned());
    }

    pub fn fail_list(&self, error: &str) {
        *self.list_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_owned());
    }

    pub fn focused(&self) -> Vec<String> {
        self.focused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn sent_text(&self) -> Vec<(String, String)> {
        self.sent_text
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn closed(&self) -> Vec<String> {
        self.closed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn ensure_open(&self, win_id: &str, operation: &str) -> Result<u64, LaunchError> {
        let windows = self.list_windows().map_err(|e| LaunchError {
            operation: operation.to_owned(),
            detail: e.detail,
        })?;
        den::launcher::ensure_window_exists_in(&windows, win_id, operation)
    }
}

impl TerminalControl for FakeTerminalControl {
    fn list_windows(&self) -> Result<Vec<KittyWindow>, LaunchError> {
        if let Some(detail) = self
            .list_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(LaunchError {
                operation: "list kitty windows".to_owned(),
                detail,
            });
        }
        Ok(self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone())
    }

    fn focus_window(&self, win_id: &str) -> Result<(), LaunchError> {
        let operation = format!("focus kitty window {win_id}");
        self.ensure_open(win_id, &operation)?;
        self.focused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(win_id.to_owned());
        Ok(())
    }

    fn get_window_text(&self, win_id: &str) -> Result<String, LaunchError> {
        let operation = format!("read kitty window {win_id}");
        self.ensure_open(win_id, &operation)?;
        Ok(self
            .window_text
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(win_id)
            .cloned()
            .unwrap_or_default())
    }

    fn send_text(
        &self,
        win_id: &str,
        expected_session: &str,
        text: &str,
    ) -> Result<(), LaunchError> {
        let operation = format!("send text to kitty window {win_id}");
        let windows = self.list_windows().map_err(|e| LaunchError {
            operation: operation.to_owned(),
            detail: e.detail,
        })?;
        let win_num = den::launcher::ensure_window_exists_in(&windows, win_id, &operation)?;
        let matches_session = windows
            .iter()
            .find(|w| w.id == win_num)
            .is_some_and(|w| den::launcher::window_matches_session(w, expected_session));
        if !matches_session {
            return Err(LaunchError {
                operation,
                detail: format!(
                    "kitty window {win_num} is no longer running Claude session {expected_session}"
                ),
            });
        }
        self.sent_text
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((win_id.to_owned(), text.to_owned()));
        Ok(())
    }

    fn close_window(&self, win_id: &str) -> Result<(), LaunchError> {
        let operation = format!("close kitty window {win_id}");
        let win_num = self.ensure_open(win_id, &operation)?;
        self.closed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(win_id.to_owned());
        self.windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| w.id != win_num);
        Ok(())
    }
}

/// In-memory Job records.
#[derive(Default)]
pub struct FakeJobs {
    records: Mutex<Vec<JobRecord>>,
    load_error: Mutex<Option<JobStoreError>>,
    next_update_error: Mutex<Option<JobStoreError>>,
}

impl FakeJobs {
    pub fn records(&self) -> Vec<JobRecord> {
        self.records.lock().expect("lock").clone()
    }

    pub fn holding(&self, job: JobRecord) {
        self.records.lock().expect("lock").push(job);
    }

    pub fn fail_load(&self, error: JobStoreError) {
        *self.load_error.lock().expect("lock") = Some(error);
    }

    pub fn fail_next_update_outcome(&self, error: JobStoreError) {
        *self.next_update_error.lock().expect("lock") = Some(error);
    }
}

impl JobStore for FakeJobs {
    fn load(&self) -> Result<Vec<JobRecord>, JobStoreError> {
        match self.load_error.lock().expect("lock").clone() {
            Some(error) => Err(error),
            None => Ok(self.records()),
        }
    }

    fn record(&self, job: &JobRecord) -> Result<(), JobStoreError> {
        self.records.lock().expect("lock").push(job.clone());
        Ok(())
    }

    fn update_outcome(&self, session: &str, outcome: &JobOutcome) -> Result<bool, JobStoreError> {
        if let Some(error) = self
            .next_update_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return Err(error);
        }
        if let Some(error) = self
            .load_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Err(error);
        }
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(den::jobs::apply_outcome(&mut records, session, outcome))
    }
}

/// A clock that always says the same time.
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// A clock the test moves forward, as time passes during a call.
pub struct MovingClock(pub Mutex<Timestamp>);

impl MovingClock {
    pub fn advance(&self, by: jiff::SignedDuration) {
        let mut now = self.0.lock().expect("lock");
        *now = now.checked_add(by).expect("in range");
    }
}

impl Clock for MovingClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("lock")
    }
}

/// An in-memory cache: `load` answers with what was last stored (or a scripted
/// answer), `store` records every write.
#[derive(Default)]
pub struct FakeCache {
    held: Mutex<Option<CachedObservation>>,
    load_answer: Mutex<Option<Result<Option<CachedObservation>, CacheError>>>,
    stored: Mutex<Vec<CachedObservation>>,
}

impl FakeCache {
    /// A cache already holding `cached`.
    pub fn holding(cached: CachedObservation) -> Self {
        let cache = Self::default();
        *cache.held.lock().expect("lock") = Some(cached);
        cache
    }

    /// The next `load` answers with `answer` instead of what is held.
    pub fn answer_load(&self, answer: Result<Option<CachedObservation>, CacheError>) {
        *self.load_answer.lock().expect("lock") = Some(answer);
    }

    /// Every Observation stored, in order.
    pub fn stored(&self) -> Vec<CachedObservation> {
        self.stored.lock().expect("lock").clone()
    }
}

impl ObservationCache for FakeCache {
    fn load(&self) -> Result<Option<CachedObservation>, CacheError> {
        match self.load_answer.lock().expect("lock").take() {
            Some(answer) => answer,
            None => Ok(self.held.lock().expect("lock").clone()),
        }
    }

    fn store(&self, cached: &CachedObservation) -> Result<(), CacheError> {
        self.stored.lock().expect("lock").push(cached.clone());
        *self.held.lock().expect("lock") = Some(cached.clone());
        Ok(())
    }
}

/// Upstream choices in memory: what `load` answers, and every `store`.
#[derive(Default)]
pub struct FakeUpstreams {
    held: Mutex<UpstreamTargets>,
    stored: Mutex<Vec<UpstreamTargets>>,
    store_error: Mutex<Option<UpstreamStoreError>>,
    load_error: Mutex<Option<UpstreamStoreError>>,
}

impl FakeUpstreams {
    /// A store already holding `upstreams` (set in an earlier session).
    pub fn holding(upstreams: UpstreamTargets) -> Self {
        Self {
            held: Mutex::new(upstreams),
            ..Self::default()
        }
    }

    /// Loading fails with `error` (an unreadable file).
    pub fn failing_load(error: UpstreamStoreError) -> Self {
        Self {
            load_error: Mutex::new(Some(error)),
            ..Self::default()
        }
    }

    /// Every set of choices stored, in order.
    pub fn stored(&self) -> Vec<UpstreamTargets> {
        self.stored.lock().expect("lock").clone()
    }

    /// The next stores fail with `error`.
    pub fn fail_store(&self, error: UpstreamStoreError) {
        *self.store_error.lock().expect("lock") = Some(error);
    }
}

impl UpstreamStore for FakeUpstreams {
    fn load(&self) -> Result<UpstreamTargets, UpstreamStoreError> {
        if let Some(error) = self.load_error.lock().expect("lock").clone() {
            return Err(error);
        }
        Ok(self.held.lock().expect("lock").clone())
    }

    fn store(&self, upstreams: &UpstreamTargets) -> Result<(), UpstreamStoreError> {
        if let Some(error) = self.store_error.lock().expect("lock").clone() {
            return Err(error);
        }
        self.stored.lock().expect("lock").push(upstreams.clone());
        upstreams.clone_into(&mut self.held.lock().expect("lock"));
        Ok(())
    }
}

pub fn ports(github: Arc<FakeGitHub>, now: Timestamp) -> Ports {
    ports_with_cache(github, Arc::new(FakeCache::default()), now)
}

pub fn ports_with_cache(github: Arc<FakeGitHub>, cache: Arc<FakeCache>, now: Timestamp) -> Ports {
    Ports {
        github,
        linear: Arc::new(FakeLinear::default()),
        linear_writer: Arc::new(FakeLinearWriter::default()),
        cache,
        workspace: Arc::new(FakeWorkspace::default()),
        launcher: Arc::new(FakeLauncher::default()),
        jobs: Arc::new(FakeJobs::default()),
        upstreams: Arc::new(FakeUpstreams::default()),
        clock: Arc::new(FixedClock(now)),
        terminal_control: None,
    }
}

type Script = dyn Fn(&GraphQlRequest) -> Result<GraphQlResponse, TransportError> + Send + Sync;

/// A GraphQL transport answering from a closure, recording every request.
pub struct ScriptedGraphQl {
    script: Box<Script>,
    requests: Mutex<Vec<GraphQlRequest>>,
}

impl ScriptedGraphQl {
    pub fn new(
        script: impl Fn(&GraphQlRequest) -> Result<GraphQlResponse, TransportError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            script: Box::new(script),
            requests: Mutex::default(),
        }
    }

    pub fn requests(&self) -> Vec<GraphQlRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl GraphQl for ScriptedGraphQl {
    fn execute(&self, request: &GraphQlRequest) -> Result<GraphQlResponse, TransportError> {
        self.requests.lock().expect("lock").push(request.clone());
        (self.script)(request)
    }
}

/// The operation name of a request (`query OwnerRepos(…)` gives "OwnerRepos").
pub fn operation(request: &GraphQlRequest) -> String {
    request
        .query
        .lines()
        .find_map(|l| l.trim().strip_prefix("query "))
        .and_then(|rest| rest.split(['(', ' ', '{']).next())
        .unwrap_or_default()
        .to_owned()
}

/// A response with `data` and no errors.
pub fn data(value: serde_json::Value) -> GraphQlResponse {
    GraphQlResponse {
        data: Some(value),
        errors: Vec::new(),
    }
}

/// A PR ref as the fakes key it: `refs/pull/<number>/head`.
fn pull_ref(number: u64) -> String {
    format!("refs/pull/{number}/head")
}
