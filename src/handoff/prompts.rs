//! The prompts file (`$XDG_CONFIG_HOME/den/prompts.toml`): one template per Next
//! Step kind. A missing file, or a kind it doesn't mention, uses the default; a
//! malformed file is an error with the file and line, never ignored. A template
//! that is well formed but lacks a placeholder its kind requires (a
//! `request_review` without `{reviewers}`, valid before #39) makes only its own
//! kind unusable ([`Prompts::unusable`]): den refuses that kind with the file
//! and line, and every other kind launches as before.
//!
//! ```toml
//! address_review = "/gh-resolve {url}{review_notes}"
//! fix_ci = "/diagnosing-bugs CI fails on {url}; you are on {branch}. Find out why and fix it."
//! ```
//!
//! Placeholders: `{repo}` (`owner/name`), `{number}`, `{url}`, `{title}`,
//! `{branch}`; `{{` and `}}` are literal braces. Prompts reference the Work Item
//! by URL and identifiers; the defaults never use `{title}`, and nothing can
//! insert Issue or PR body text, so text written by others can't steer a Job.
//!
//! `request_review` alone also has `{reviewers}` (the logins and `org/team`s
//! chosen on the sheet, comma-separated), which it must use, and
//! `{announcement}` (#39). With a Slack channel in the Owner's Linear Workflow,
//! `{announcement}` is the best-effort announcement step with the
//! separate-outcomes and no-blind-resend rules; without one, it only asks for
//! the request's outcome, so the prompt has no announcement step. den never
//! touches Slack: the channel is an opaque string in the prompt.
//!
//! `land` alone has `{members}` (the members to land, in landing order, each
//! as its URL and full head commit), which it must use, and `{held}` (the
//! held members' URLs after a colon, or nothing) (#40). The default tells the
//! Job to merge each member pinned to its head, wait for an observed merge
//! before the next, stop at the first failure or unexpected state, report
//! each member as merged, queued, failed or not attempted, and never merge a
//! held member, undo a merge or touch another Pull Request.
//!
//! `merge` (#72) alone has `{head}` (the full head commit den observed),
//! which it must use, so a Merge Job is always pinned to the head den decided
//! on. `merge` and `land` have `{merge_method}`: with the Repo's
//! `merge_method`, its `gh pr merge` flag (`--squash`, `--merge`,
//! `--rebase`); without one, the instruction to use what the repository
//! allows and ask when it allows more than one. A Land whose members' Repos
//! differ gets each Repo's own method.
//!
//! `review_linear` (#41) is the Review Job's template in an Owner with a
//! Linear Workflow, beside `review` for every other Owner. It alone has
//! `{linear_context}` (for a Pull Request in a Landing Group, its Linear
//! Issues' identifiers and URLs; nothing otherwise) and `{verdict_only}`
//! (the instruction to return a verdict without editing, committing,
//! approving, requesting changes or posting), and it must use both.
//!
//! `address_review` alone has `{review_notes}` (#76, spec 0004 stories 37, 47
//! and 53). It positions den's instructions; omitting it appends them.
//! Complete observations with no blocking body Points add nothing. Otherwise
//! the notes preserve Point numbers, reserve needs-decision Points for the
//! user, and withhold the list when coverage is incomplete. They include
//! links, identifiers and states only, never review text or marker summaries.
//!
//! `implement_linear` (#38) is a Linear Issue's Start or Implement template.
//! It alone has `{identifier}`; defaults carry no issue title or description.

use crate::config::{Location, location_of};
use crate::decide::points::{PointRef, PointState, ReviewPoints};
use crate::domain::{LinearWorkflowPolicy, MergeMethod, NextStep};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
use toml::Spanned;

pub const PROMPTS_FILE: &str = "prompts.toml";
/// The longest prompt template den accepts, in characters.
pub const MAX_TEMPLATE_CHARS: usize = 4_000;

const PLACEHOLDERS: [&str; 5] = ["repo", "number", "url", "title", "branch"];
/// Placeholders only the Request review template has (#39).
const REQUEST_REVIEW_PLACEHOLDERS: [&str; 2] = ["reviewers", "announcement"];
/// Placeholders only the Merge template has (#72); Land shares `merge_method`.
const MERGE_PLACEHOLDERS: [&str; 2] = ["head", "merge_method"];
/// Placeholders only the Land template has (#40); Merge shares `merge_method`.
const LAND_PLACEHOLDERS: [&str; 3] = ["members", "held", "merge_method"];
/// Placeholders only the Address review template has (#76).
const ADDRESS_REVIEW_PLACEHOLDERS: [&str; 1] = ["review_notes"];
/// Placeholders only the Review (Linear) template has (#41).
const REVIEW_LINEAR_PLACEHOLDERS: [&str; 2] = ["linear_context", "verdict_only"];
/// The prompts-file key of the Review (Linear) template.
pub const REVIEW_LINEAR_KEY: &str = "review_linear";
/// The prompts-file key of a Linear Issue's Start or Implement Job.
pub const IMPLEMENT_LINEAR_KEY: &str = "implement_linear";
const IMPLEMENT_LINEAR_PLACEHOLDERS: [&str; 1] = ["identifier"];
/// Spec 0004, story 66: a Job that can't read the Linear Issue (it never gets
/// den's Linear key, ADR-0007) stops rather than guessing from the identifier.
pub const DEFAULT_IMPLEMENT_LINEAR: &str =
    "/implement {identifier} {url} in {repo}. If you can't read the Linear Issue, stop and say so.";

/// The file's key for a Next Step kind: "Address review" → `address_review`.
pub fn step_key(step: NextStep) -> String {
    step.label().to_ascii_lowercase().replace(' ', "_")
}

/// Which template a Job's prompt comes from: its Next Step's, or, for a
/// Review Job in a Linear Workflow, Review (Linear)'s (#41).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PromptKind {
    Step(NextStep),
    /// A Review Job for a Pull Request of an Owner with a Linear Workflow:
    /// verdict only, with the Linear context.
    ReviewLinear,
    /// A Start or Implement Job for a Linear Issue.
    ImplementLinear,
}

impl From<NextStep> for PromptKind {
    fn from(step: NextStep) -> Self {
        Self::Step(step)
    }
}

impl PromptKind {
    /// Every kind, in the prompts file's order.
    pub fn all() -> impl Iterator<Item = Self> {
        NextStep::ALL
            .into_iter()
            .map(Self::Step)
            .chain([Self::ReviewLinear, Self::ImplementLinear])
    }

    /// The template a Job for `step` uses, given its Owner's Linear Workflow
    /// `policy` (the empty one without a workflow).
    pub fn for_job(step: NextStep, policy: &LinearWorkflowPolicy) -> Self {
        match step {
            NextStep::Review if policy.reviews_verdict_only() => Self::ReviewLinear,
            step => Self::Step(step),
        }
    }

    /// The prompts file's key: `address_review`, `review_linear`.
    pub fn key(self) -> String {
        match self {
            Self::Step(step) => step_key(step),
            Self::ReviewLinear => REVIEW_LINEAR_KEY.to_owned(),
            Self::ImplementLinear => IMPLEMENT_LINEAR_KEY.to_owned(),
        }
    }

    /// The placeholders only this kind has.
    fn own_placeholders(self) -> &'static [&'static str] {
        match self {
            Self::Step(NextStep::RequestReview) => &REQUEST_REVIEW_PLACEHOLDERS,
            Self::Step(NextStep::Merge) => &MERGE_PLACEHOLDERS,
            Self::Step(NextStep::Land) => &LAND_PLACEHOLDERS,
            Self::Step(NextStep::AddressReview) => &ADDRESS_REVIEW_PLACEHOLDERS,
            Self::ReviewLinear => &REVIEW_LINEAR_PLACEHOLDERS,
            Self::ImplementLinear => &IMPLEMENT_LINEAR_PLACEHOLDERS,
            Self::Step(_) => &[],
        }
    }

    /// The placeholders this kind's template must use, each with what the
    /// Job would lose without it: a Request review Job learns whom to ask
    /// only from `{reviewers}`, a verdict-only Review Job its Linear Issue and
    /// its limits only from `{linear_context}` and `{verdict_only}`, and a
    /// Land Job its approved member heads only from `{members}`, and a Merge
    /// Job the head den decided on only from `{head}`.
    fn required_placeholders(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Step(NextStep::Merge) => {
                &[("head", "or the Job isn't pinned to the head den observed")]
            }
            Self::Step(NextStep::RequestReview) => {
                &[("reviewers", "or the Job never gets what the sheet chose")]
            }
            Self::Step(NextStep::Land) => {
                &[("members", "or the Job never gets what the sheet chose")]
            }
            Self::ReviewLinear => &[
                (
                    "linear_context",
                    "or the Job never learns which Linear Issue the Pull Request is for",
                ),
                (
                    "verdict_only",
                    "or the Job is never told to return a verdict only",
                ),
            ],
            Self::Step(_) | Self::ImplementLinear => &[],
        }
    }

    /// The kinds that own `placeholder` (`{merge_method}` has two).
    fn owners_of(placeholder: &str) -> Vec<Self> {
        Self::all()
            .filter(|kind| kind.own_placeholders().contains(&placeholder))
            .collect()
    }
}

/// Add screenshots' default (#79; spec 0004, story 62): decide, capture
/// matching pairs, add a Before | After table, edit only that section.
pub const DEFAULT_ADD_SCREENSHOTS: &str = "Pull Request {repo}#{number} ({url}) is in a Repo that needs screenshots, and its body has none. You are on its head branch {branch}. First decide whether this Pull Request changes anything visible. If it doesn't, add a line saying exactly \"No visual change\" to the Pull Request body. If it does, capture matching before and after screenshots of each view it changes, and add a `## Screenshots` section with a Before | After table holding them. Edit only that section of the Pull Request body and change nothing else on the Pull Request.";

/// The default template for each kind (spec, "Launch handoff").
pub fn default_template(step: NextStep) -> &'static str {
    match step {
        NextStep::AddressReview => "/gh-resolve {url}{review_notes}",
        // Generic on purpose (#79): how to capture and upload belongs in the
        // user's own `add_screenshots` template. den ships no uploader.
        NextStep::AddScreenshots => DEFAULT_ADD_SCREENSHOTS,
        NextStep::Review => "/code-review {url}",
        NextStep::FixCi => {
            "/diagnosing-bugs CI is failing for {url}. You are on branch {branch}. Find out why and fix it."
        }
        NextStep::Implement => "/implement {url}",
        NextStep::Triage => "/triage {url}",
        NextStep::FinishDraft => {
            "Pull Request {repo}#{number} ({url}) is a draft. You are on its head branch {branch}. Finish the work, resolve conflicts and failing CI, then mark it ready for review."
        }
        NextStep::ResolveConflicts => {
            "Pull Request {repo}#{number} ({url}) conflicts with its base branch. You are on its head branch {branch}. Resolve the conflicts: merge the base branch in; don't rebase."
        }
        // A Coordination Job since #72: ask-first, pinned to the head den
        // observed, with the Repo's merge method.
        NextStep::Merge => {
            "Pull Request {repo}#{number} ({url}) is approved and its checks pass. You are on its head branch {branch}. Check that it is ready, then merge it pinned to the head den observed: gh pr merge {url} --match-head-commit {head}, using {merge_method}. If GitHub refuses because the head moved, stop and tell me; never merge another head."
        }
        NextStep::OpenPr => {
            "Branch {branch} in {repo} has unmerged commits and no Pull Request. Review its commits and open a Pull Request for it."
        }
        NextStep::PruneOrRevive => {
            "Branch {branch} in {repo} has no Pull Request and no commits for over 30 days. Work out whether to revive or prune it, and ask me before deleting anything."
        }
        // Milestone 2 (spec 0002, "Prompts"). Start launches an Implement
        // Job (#38); Request review (#39) and Land (#40) are coordination
        // Jobs; Mark for release is a Linear write den makes itself, never a
        // Job (#38).
        NextStep::Start => "/implement {url}",
        NextStep::RequestReview => {
            "Pull Request {repo}#{number} ({url}) needs review. Request reviews on GitHub from exactly these reviewers: {reviewers}. Change nothing else on the Pull Request.{announcement}"
        }
        NextStep::Land => {
            "Land the Landing Group of Linear Issue {url}. Merge exactly these Pull Requests, one at a time and in this order, each pinned to its approved head commit (gh pr merge --match-head-commit <commit>): {members}. Merge each using {merge_method}. Before merging the next one, wait until GitHub shows the previous one as merged: queued in a merge queue or set to auto-merge is not merged. Stop at the first failure or anything unexpected, such as a head that moved, a failing check or a state you didn't expect, and merge nothing more. Never merge a Pull Request in a Held Repo{held}. Never undo or revert a merge, and never change any other Pull Request. When you stop or finish, report each Pull Request above as merged, queued, failed (with the error) or not attempted."
        }
        NextStep::MarkForRelease => {
            "Linear Issue {url} can move to its release state. den makes this change itself; do nothing remote."
        }
    }
}

/// What `{announcement}` is when the Owner's Linear Workflow names a Slack
/// channel: the announcement step, then the separate-outcomes and
/// no-blind-resend rules (spec 0002, stories 65 and 66).
fn announcement_step(channel: &str) -> String {
    format!(
        " Then post one short announcement in the Slack channel {channel} naming the Pull Request by its URL and the reviewers you requested. \
The announcement is best-effort: if it fails, the review request still stands. \
Report the two as separate outcomes: the review request (done or failed, with the error), and the announcement (sent, failed, or unknown when you can't tell whether it went out). \
If you aren't sure an announcement went out, don't send it again: report it as unknown."
    )
}

/// What `{members}` is: `1. <url> at <commit>; 2. <url> at <commit>`.
fn members_list(members: &[(String, String)]) -> String {
    members
        .iter()
        .enumerate()
        .map(|(i, (url, head))| format!("{}. {url} at {head}", i + 1))
        .collect::<Vec<_>>()
        .join("; ")
}

/// What `{merge_method}` says for a Repo without a merge method (#72).
const ASK_MERGE_METHOD: &str =
    "the merge method the repository allows; if it allows more than one, ask me which to use";

/// What `{merge_method}` is for the Repos a Job merges in, in order: the one
/// method (a flag, or [`ASK_MERGE_METHOD`]) when they agree; otherwise each
/// Repo's own.
fn merge_method_text(repos: &[(String, Option<MergeMethod>)]) -> String {
    let flag_or_ask = |method: Option<MergeMethod>| {
        method.map_or_else(|| ASK_MERGE_METHOD.to_owned(), |m| m.flag().to_owned())
    };
    match repos {
        [] => ASK_MERGE_METHOD.to_owned(),
        [(_, first), rest @ ..] if rest.iter().all(|(_, method)| method == first) => {
            flag_or_ask(*first)
        }
        many => format!(
            "its Repo's own method ({})",
            many.iter()
                .map(|(repo, method)| match method {
                    Some(method) => format!("{repo}: {}", method.flag()),
                    None => format!(
                        "{repo}: the method it allows, asking me if it allows more than one"
                    ),
                })
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

/// What `{announcement}` is without a Slack channel: no announcement step,
/// only the request's outcome.
const NO_ANNOUNCEMENT: &str =
    " Then report whether the review request was made, with the error if it failed.";

/// The default Review (Linear) template (spec 0002, "Prompts").
const REVIEW_LINEAR_TEMPLATE: &str = "/code-review {url}{linear_context}{verdict_only}";

/// What `{verdict_only}` is (spec 0002, story 70).
const VERDICT_ONLY: &str = " Return your verdict to me only. Don't edit files, commit, push, approve, request changes, comment or post anywhere: I decide what gets published.";

/// Address review instructions from the same Points as the detail view.
/// Partial observations cannot establish which bodies still need splitting.
fn review_notes(points: &ReviewPoints) -> String {
    let notes = if !points.complete() {
        format!(
            " Review Point coverage is incomplete: {}. The Point list is withheld. \
Read all reviews and conversation comments on GitHub before splitting reviews or posting markers; \
missing markers in this observation do not mean a review is not yet split.",
            points.unread.join("; ")
        )
    } else {
        let listed: Vec<String> = points
            .blocking_bodies()
            .filter_map(|point| {
                let PointRef::Review { review, n } = point.reference else {
                    return None;
                };
                let action = match (n, point.state) {
                    (None, PointState::NotYetSplit) => "body not yet split".to_owned(),
                    (None, PointState::NeedsDecision) => "whole review needs my decision; do not split or post markers for this review without my explicit decision".to_owned(),
                    (Some(n), PointState::Open) => format!("existing Point {review}.{n} is open; keep its number"),
                    (Some(n), PointState::NeedsDecision) => format!("Point {review}.{n} needs my decision; do not change it without my explicit decision"),
                    _ => return None,
                };
                Some(format!("{} (review {review}): {action}", point.url.as_deref().unwrap_or("")))
            })
            .collect();
        if listed.is_empty() {
            return String::new();
        }
        format!(" Review Points to address: {}.", listed.join("; "))
    };
    format!(
        "{notes} Re-read the reviews and conversation comments before changing Points. \
Split only bodies that are not yet split, numbering from 1 within each review. \
For an already split review, address only its open Points: preserve their numbers and all settled Points; never re-split or renumber it. \
Fix, decline, mark as follow-up, or flag for my decision each open Point. \
A needs-decision Point, including a whole-review legacy decision, belongs to me: \
do not change it or publish markers for it unless I explicitly supplied its decision for this Job. \
If only decisions remain and I supplied none, ask me and stop. \
Push any commits to this PR's head branch before posting fixed markers, using the explicit push command when one is supplied; never force-push. \
Then post one comment on the pull request's conversation per review (gh pr comment, not a reply in a review thread). \
For each Point you addressed, write either <!-- den:point <review id>.<n> <state> --> \
or <!-- den:point <review id>.<n> fixed <commit> --> \
and, on the very next line, a one-line summary of what you did in your own words, not the reviewer's. \
<state> is open, declined, follow-up or needs-decision. For fixed, use the pushed commit's 7-40 hexadecimal characters without brackets. \
Examples of the two exact marker forms: <!-- den:point 12345.1 open --> and <!-- den:point 12345.1 fixed abc1234 -->; substitute the actual Point and commit."
    )
}

/// What `{linear_context}` is for a Pull Request attached to `issues`
/// (identifier, URL): nothing when it is attached to none.
fn linear_context(issues: &[(String, String)]) -> String {
    let named: Vec<String> = issues
        .iter()
        .map(|(identifier, url)| format!("{identifier} ({url})"))
        .collect();
    match named.as_slice() {
        [] => String::new(),
        [one] => format!(
            " It is attached to Linear Issue {one}: review it against what that issue asks for."
        ),
        many => format!(
            " It is attached to the Linear Issues {}: review it against what they ask for.",
            many.join(", ")
        ),
    }
}

/// The values a template's placeholders take for one Work Item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptFields {
    pub repo: String,
    pub number: Option<u64>,
    pub url: String,
    pub title: String,
    pub branch: String,
    /// Request review only: the chosen reviewers, as logins and `org/team`s.
    pub reviewers: Vec<String>,
    /// Request review only: the Owner's Slack channel, opaque.
    pub slack_channel: Option<String>,
    /// Land only: the members to land, in order, as (URL, full head commit).
    pub landing_members: Vec<(String, String)>,
    /// Land only: the held members' URLs.
    pub held_members: Vec<String>,
    /// Merge only: the full head commit den observed (#72).
    pub head: String,
    /// Merge and Land: each Repo the Job merges in, in order, with its
    /// merge method if it names one (#72).
    pub merge_methods: Vec<(String, Option<MergeMethod>)>,
    /// Review (Linear) only: the Linear Issues the Pull Request is attached
    /// to, as (identifier, URL).
    pub linear_issues: Vec<(String, String)>,
    /// A Linear Issue's identifier (`TEAM-123`); empty for GitHub Work Items.
    pub identifier: String,
    /// Address review only: observed Points and coverage. Rendering uses only
    /// body Point references, URLs and states, never summaries or reviewer text.
    pub review_notes: ReviewPoints,
}

/// The default template of any kind.
pub fn default_template_of(kind: PromptKind) -> &'static str {
    match kind {
        PromptKind::Step(step) => default_template(step),
        PromptKind::ReviewLinear => REVIEW_LINEAR_TEMPLATE,
        PromptKind::ImplementLinear => DEFAULT_IMPLEMENT_LINEAR,
    }
}

/// A template per kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompts {
    templates: BTreeMap<PromptKind, String>,
    /// Kinds whose template in the file den can't use, and why; den refuses
    /// to launch them rather than run another prompt than the file's.
    unusable: BTreeMap<PromptKind, PromptsError>,
}

impl Default for Prompts {
    fn default() -> Self {
        Self {
            templates: PromptKind::all()
                .map(|kind| (kind, default_template_of(kind).to_owned()))
                .collect(),
            unusable: BTreeMap::new(),
        }
    }
}

impl Prompts {
    /// Why the file's template for `kind` can't be used, if it can't.
    pub fn unusable(&self, kind: impl Into<PromptKind>) -> Option<&PromptsError> {
        self.unusable.get(&kind.into())
    }

    /// Every unusable template's problem, in kind order.
    pub fn problems(&self) -> impl Iterator<Item = &PromptsError> {
        self.unusable.values()
    }

    pub fn template(&self, kind: impl Into<PromptKind>) -> &str {
        let kind = kind.into();
        self.templates
            .get(&kind)
            .map_or_else(|| default_template_of(kind), String::as_str)
    }

    /// `kind`'s template uses `{placeholder}`.
    pub fn uses(&self, kind: impl Into<PromptKind>, placeholder: &str) -> bool {
        let kind = kind.into();
        // Templates are validated when loaded (defaults included), so this
        // check only lists what they use.
        check(self.template(kind), kind).is_ok_and(|used| used.iter().any(|u| u == placeholder))
    }

    /// The prompt of `kind` with `fields` filled in.
    pub fn render(&self, kind: impl Into<PromptKind>, fields: &PromptFields) -> String {
        // Templates are validated when loaded, so every placeholder is known.
        let kind = kind.into();
        let mut prompt = fill(self.template(kind), fields);
        // Existing custom templates still receive den's instructions (#106).
        if kind == PromptKind::Step(NextStep::AddressReview) && !self.uses(kind, "review_notes") {
            prompt.push_str(&review_notes(&fields.review_notes));
        }
        prompt
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptsError {
    #[error("cannot read {}: {error}", path.display())]
    Unreadable { path: PathBuf, error: String },
    #[error("{}{}: {message}", path.display(), location.map(|l| format!(", {l}")).unwrap_or_default())]
    Malformed {
        path: PathBuf,
        location: Option<Location>,
        message: String,
    },
}

/// Reads the prompts file; a missing file means the defaults.
pub fn load(path: &Path) -> Result<Prompts, PromptsError> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(path, &text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Prompts::default()),
        Err(e) => Err(PromptsError::Unreadable {
            path: path.to_owned(),
            error: e.to_string(),
        }),
    }
}

/// Parses prompts-file text; `path` is used only in errors.
pub fn parse(path: &Path, text: &str) -> Result<Prompts, PromptsError> {
    let malformed =
        |span: Option<std::ops::Range<usize>>, message: String| PromptsError::Malformed {
            path: path.to_owned(),
            location: span.map(|s| location_of(text, s.start)),
            message,
        };
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Raw(BTreeMap<String, Spanned<String>>);
    let Raw(raw) = toml::from_str(text).map_err(|e| malformed(e.span(), e.message().to_owned()))?;

    let mut prompts = Prompts::default();
    for (key, value) in raw {
        let span = value.span();
        let Some(kind) = PromptKind::all().find(|k| k.key() == key) else {
            let known: Vec<String> = PromptKind::all().map(PromptKind::key).collect();
            return Err(malformed(
                Some(span),
                format!(
                    "{key:?} is not a Next Step kind; use one of {}",
                    known.join(", ")
                ),
            ));
        };
        let template = value.into_inner();
        if template.trim().is_empty() {
            return Err(malformed(Some(span), format!("`{key}` is empty")));
        }
        if template.chars().count() > MAX_TEMPLATE_CHARS {
            return Err(malformed(
                Some(span),
                format!("`{key}` is longer than {MAX_TEMPLATE_CHARS} characters"),
            ));
        }
        let used = check(&template, kind)
            .map_err(|problem| malformed(Some(span.clone()), format!("`{key}`: {problem}")))?;
        if let Some(missing) = missing_required(kind, &used) {
            prompts
                .unusable
                .insert(kind, malformed(Some(span), missing));
            continue;
        }
        prompts.templates.insert(kind, template);
    }
    Ok(prompts)
}

/// Checks every `{…}` in `kind`'s `template` is a placeholder it has; returns
/// the placeholders it uses.
fn check(template: &str, kind: PromptKind) -> Result<Vec<String>, String> {
    let usable: Vec<&str> = PLACEHOLDERS
        .iter()
        .chain(kind.own_placeholders())
        .copied()
        .collect();
    let mut used: Vec<String> = Vec::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '{' => {
                let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
                if !usable.contains(&name.as_str()) {
                    let what = match PromptKind::owners_of(&name).as_slice() {
                        [] => "unknown placeholder".to_owned(),
                        [owner] => format!("the {}-only placeholder", owner.key()),
                        owners => format!(
                            "a placeholder only {} have:",
                            owners
                                .iter()
                                .map(|owner| owner.key())
                                .collect::<Vec<_>>()
                                .join(" and ")
                        ),
                    };
                    return Err(format!("{what} {{{name}}}; use {}", spelled(&usable)));
                }
                used.push(name);
            }
            '}' => return Err("a lone `}`: write `}}` for a literal brace".to_owned()),
            _ => {}
        }
    }
    Ok(used)
}

/// Why a template of `kind` that uses `used` lacks a placeholder `kind`
/// needs ([`PromptKind::required_placeholders`]), if it does.
fn missing_required(kind: PromptKind, used: &[String]) -> Option<String> {
    let (missing, why) = kind
        .required_placeholders()
        .iter()
        .find(|(needed, _)| !used.iter().any(|u| u == needed))?;
    Some(format!("`{}` must use {{{missing}}}, {why}", kind.key()))
}

/// `{a}, {b}, …`.
fn spelled(placeholders: &[&str]) -> String {
    placeholders
        .iter()
        .map(|p| format!("{{{p}}}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fill(template: &str, fields: &PromptFields) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
                match name.as_str() {
                    "identifier" => out.push_str(&fields.identifier),
                    "repo" => out.push_str(&fields.repo),
                    "number" => {
                        out.push_str(&fields.number.map(|n| n.to_string()).unwrap_or_default())
                    }
                    "url" => out.push_str(&fields.url),
                    "title" => out.push_str(&fields.title),
                    "branch" => out.push_str(&fields.branch),
                    "reviewers" => out.push_str(&fields.reviewers.join(", ")),
                    "announcement" => match &fields.slack_channel {
                        Some(channel) => out.push_str(&announcement_step(channel)),
                        None => out.push_str(NO_ANNOUNCEMENT),
                    },
                    "members" => out.push_str(&members_list(&fields.landing_members)),
                    "held" if !fields.held_members.is_empty() => {
                        out.push_str(": ");
                        out.push_str(&fields.held_members.join(", "));
                    }
                    "head" => out.push_str(&fields.head),
                    "merge_method" => out.push_str(&merge_method_text(&fields.merge_methods)),
                    "linear_context" => out.push_str(&linear_context(&fields.linear_issues)),
                    "verdict_only" => out.push_str(VERDICT_ONLY),
                    "review_notes" => out.push_str(&review_notes(&fields.review_notes)),
                    _ => {}
                }
            }
            other => out.push(other),
        }
    }
    out
}
