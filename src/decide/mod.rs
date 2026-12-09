//! The decision engine (test seam 1):
//! `decide(Observation, viewers, policies, now) -> Decisions`.
//!
//! Pure: no I/O, no clock reads, deterministic. `viewers` says who "me" is (the
//! GitHub viewer, and a Linear viewer per workspace) and `policies`
//! holds each Owner's Linear Workflow policy, which is empty, and changes
//! nothing, for an Owner without one. Decisions are made on the whole
//! Observation; Scope filtering comes after (`crate::ordering`). Each Work Item kind has its own
//! module with its own rules; this module only dispatches and defines what a
//! Decision is. Adding a kind's rules means editing that kind's module only.
//! Before any rule runs, `correlation` builds the Observation's Landing
//! Groups once (#35); the Linear Issue rules read them, and each Pull
//! Request's and Linear Issue's Decision carries its part (`Decision.landing`).
//! Pull Requests are decided first: a member that would Merge "lands with" its
//! Linear Issue instead, and the Linear Issue rules then read the members'
//! own Decisions to decide Land (#37).

mod attribution;
mod branch;
pub mod correlation;
mod issue;
pub mod linear_issue;

pub use linear_issue::{DEPLOYMENTS_UNSEEN, EVIDENCE_PREFIX};
pub mod points;
mod pull_request;
mod run;

pub use attribution::Attribution;
pub use correlation::{Correlation, Landing, correlate};

use crate::domain::{
    CoverageEntry, LinearWorkflowPolicy, NextStep, Observation, Policies, RepoId, UpstreamTargets,
    Viewers, WaitingOn, WorkItemId,
    facts::{LinearPriority, Reviewer},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What the list shows about a Work Item, independent of its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: WorkItemId,
    /// A Linear Issue's identifier (`TEAM-123`): shown, never compared.
    /// `None` for GitHub Work Items, whose reference comes from their id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub title: String,
    pub url: String,
    pub updated_at: Timestamp,
}

impl WorkItem {
    /// The short reference shown beside the Repo or Owner: `#12`, a branch
    /// name, a workflow, a Linear identifier.
    pub fn reference(&self) -> String {
        self.identifier
            .clone()
            .unwrap_or_else(|| self.id.reference())
    }
}

/// Why a Next Step won (or why there is none), what else holds, what is unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explanation {
    /// The rule that produced the Next Step, e.g. "the PR is a draft".
    pub winning_rule: Option<String>,
    /// Why no rule matched, when there is no Next Step.
    pub no_step_reason: Option<String>,
    /// Other conditions that also hold, e.g. "2 failing checks".
    pub other_conditions: Vec<String>,
    /// Facts den could not establish, e.g. "mergeability not computed yet".
    pub unknowns: Vec<String>,
}

/// The decision for one Work Item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub item: WorkItem,
    pub next_step: Option<NextStep>,
    pub waiting_on: WaitingOn,
    /// Why it is Waiting On whoever it is.
    pub waiting_reason: String,
    /// den could not establish who owes the step; kept visible, Waiting On nobody.
    pub unattributed: bool,
    pub explanation: Explanation,
    /// Coverage of the sources this item's facts came from.
    pub coverage: Vec<CoverageEntry>,
    /// When the facts behind this Decision were observed.
    pub observed_at: Timestamp,
    /// Set when the Work Item would Merge but is held back, so it has no Next
    /// Step: held for release (#36) or landing with its Linear Issue (#37).
    /// `None` otherwise, and always for Owners without a Linear Workflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back: Option<HeldBack>,
    /// The Next Step this Work Item would have, had its Repo not stopped
    /// tracking that kind (`skip`, spec 0003). Set only when the Decision has
    /// no Next Step because of it; the list leaves such Work Items out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_tracked: Option<NextStep>,
    /// For a PR of an Owner with a Linear Workflow: who to ask on Request
    /// review (#36). The configured reviewers plus those awaiting re-review,
    /// minus fresh approvers, pending requests and the author. `None` for
    /// every other Work Item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_reviewers: Option<Vec<Reviewer>>,
    /// Where the Work Item stands in Landing Groups (#35): a Linear Issue's
    /// members and hints, a Pull Request's groups and "possibly for". Empty
    /// for everything else, and left out of the stored form then, so
    /// milestone 1's Decisions read and compare unchanged.
    #[serde(default, skip_serializing_if = "Landing::is_empty")]
    pub landing: Landing,
    /// Where a Start falls among Starts (#33); `None` for every other Next
    /// Step, which order by update time alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_order: Option<StartOrder>,
    /// Set when [`Self::suggested_reviewers`] could not be filtered in full,
    /// saying what den did not read ("not every review request was read"):
    /// someone listed may already have approved or been asked. `None` when
    /// the set is exact, and for every Work Item without suggested reviewers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_reviewers_unread: Option<String>,
    /// Whether any observed Review Point on this Pull Request has
    /// [`PointState::NeedsDecision`](points::PointState::NeedsDecision).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_needs_decision: bool,
}

/// Why a PR that would Merge has no Next Step (spec 0002: "would Merge" is
/// then filtered). Each reads in monochrome by its own text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeldBack {
    /// The PR is in a Held Repo: it is held for a release, not merged (#36).
    ForRelease,
    /// The PR is an attached member of these Linear Issues' Landing Groups
    /// (their identifiers, `TEAM-123`): it lands with its group, through the
    /// Linear Issue's Land, never by itself (#37).
    LandsWith { identifiers: Vec<String> },
}

impl HeldBack {
    /// The marker shown instead of a Next Step: "held for release", "lands
    /// with TEAM-123".
    pub fn label(&self) -> String {
        match self {
            Self::ForRelease => "held for release".to_owned(),
            Self::LandsWith { identifiers } => format!("lands with {}", identifiers.join(", ")),
        }
    }
}

/// Where a **Start** falls among Starts (spec 0002, "Ordering": priority, then
/// active cycle, then oldest first). Lower comes first: the fields compare in
/// declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StartOrder {
    /// Linear's priority as urgency: urgent 0, high 1, medium 2, low 3, a
    /// number den doesn't know 4, no priority 5 (see [`StartOrder::urgency`]).
    pub urgency: u8,
    /// `false` when the issue is in its team's active cycle, so those come first.
    pub outside_active_cycle: bool,
    /// When the issue was created: the oldest comes first.
    pub created_at: Timestamp,
}

impl StartOrder {
    /// Linear's priority as an urgency rank (lower is more urgent). Linear's
    /// own number puts "no priority" (0) first; den puts it last.
    pub fn urgency(priority: LinearPriority) -> u8 {
        match priority {
            LinearPriority::Urgent => 0,
            LinearPriority::High => 1,
            LinearPriority::Medium => 2,
            LinearPriority::Low => 3,
            LinearPriority::Other(_) => 4,
            LinearPriority::None => 5,
        }
    }
}

impl Decision {
    /// Builds a Decision, attaching the coverage that applies to the item.
    pub fn new(
        ctx: &Context<'_>,
        item: WorkItem,
        next_step: Option<NextStep>,
        attribution: Attribution,
        explanation: Explanation,
    ) -> Self {
        let coverage = ctx.observation.coverage.applicable_to(&item.id);
        let observed_at = ctx.observation.observed_at_of(&item.id);
        Self {
            item,
            next_step,
            waiting_on: attribution.waiting_on,
            waiting_reason: attribution.reason,
            unattributed: attribution.unattributed,
            explanation,
            coverage,
            observed_at,
            held_back: None,
            not_tracked: None,
            suggested_reviewers: None,
            landing: Landing::default(),
            start_order: None,
            suggested_reviewers_unread: None,
            has_needs_decision: false,
        }
    }
}

/// Everything a kind's rules may look at.
pub struct Context<'a> {
    pub observation: &'a Observation,
    pub viewers: &'a Viewers<'a>,
    /// Each Owner's Linear Workflow policy; read it through [`Context::policy`].
    pub policies: &'a Policies,
    pub now: Timestamp,
    /// The forks whose target is their Upstream (#13): their Branches must have
    /// been compared against the Upstream's default branch.
    pub upstreams: &'a UpstreamTargets,
    /// The Observation's Landing Groups (#35), built once before any rule.
    pub correlation: &'a Correlation,
}

impl Context<'_> {
    /// The Linear Workflow policy of `owner`: the empty policy, which changes
    /// nothing, when `owner` has no Linear Workflow.
    pub fn policy(&self, owner: &str) -> &LinearWorkflowPolicy {
        self.policies.for_owner(owner)
    }

    /// The configured legacy marker prefixes (#75).
    pub fn legacy_marker_prefixes(&self) -> &[String] {
        self.policies.legacy_marker_prefixes()
    }

    /// The Next Step kinds `repo` doesn't track (`skip`, spec 0003).
    pub fn skips(&self, repo: &RepoId) -> &BTreeSet<NextStep> {
        self.policies.skips().for_repo(repo)
    }

    /// Whether `repo` requires screenshots (`screenshots = true`, #79).
    pub fn requires_screenshots(&self, repo: &RepoId) -> bool {
        self.policies.requires_screenshots(repo)
    }
}

/// A Decision whose Next Step its Repo doesn't track (spec 0003), as no Next
/// Step. The kind's rule held, so the reason keeps its words; whoever owed
/// the step owes nothing now. A Linear Issue has no Repo and is never
/// withheld.
fn withhold_not_tracked(ctx: &Context<'_>, mut decision: Decision) -> Decision {
    let step = match (decision.next_step, decision.item.id.repo()) {
        (Some(step), Some(repo)) if ctx.skips(repo).contains(&step) => step,
        _ => return decision,
    };
    let why = decision.explanation.winning_rule.take().unwrap_or_default();
    decision.explanation.no_step_reason = Some(not_tracked_note(step, &why));
    decision.next_step = None;
    decision.not_tracked = Some(step);
    decision.waiting_on = WaitingOn::Nobody;
    decision.waiting_reason = "no Next Step, so nobody owes one".to_owned();
    decision.unattributed = false;
    decision
}

/// How an Explanation says that a kind's rule held in a Repo that doesn't
/// track the kind (spec 0003).
pub(crate) fn not_tracked_note(step: NextStep, why: &str) -> String {
    format!("{} is not tracked in this Repo (skip): {why}", step.label())
}

/// Decides every Work Item in the Observation, in kind order (Pull Requests,
/// Issues, Branches, Runs, Linear Issues) and source order within a kind. Sorting for display
/// is `crate::ordering`'s job.
///
/// Every fork is its own target (ADR-0003); [`decide_with`] takes the forks
/// whose target is their Upstream.
pub fn decide(
    observation: &Observation,
    viewers: &Viewers,
    policies: &Policies,
    now: Timestamp,
) -> Vec<Decision> {
    decide_with(
        observation,
        viewers,
        policies,
        &UpstreamTargets::default(),
        now,
    )
}

/// [`decide`], with `upstreams` naming the forks whose target is their Upstream.
pub fn decide_with(
    observation: &Observation,
    viewers: &Viewers,
    policies: &Policies,
    upstreams: &UpstreamTargets,
    now: Timestamp,
) -> Vec<Decision> {
    let correlation = correlate(observation);
    let ctx = Context {
        observation,
        viewers,
        policies,
        now,
        upstreams,
        correlation: &correlation,
    };
    let mut decisions = pull_request::decide_all(&ctx);
    // A Pull Request's groups only turn its Merge into "lands with" (#37);
    // its Decision carries them for the list and the detail.
    for decision in &mut decisions {
        if let WorkItemId::PullRequest { repo, number } = &decision.item.id {
            decision.landing = correlation.for_pull_request(repo, *number);
        }
    }
    // Land reads each member's own Decision.
    let linear_issues = linear_issue::decide_all(&ctx, &decisions);
    // Issues, Branches and Runs have one candidate Next Step each, so a kind
    // their Repo doesn't track leaves them with none (spec 0003). Pull
    // Requests apply skips in their own rule table.
    for kind in [
        issue::decide_all(&ctx),
        branch::decide_all(&ctx),
        run::decide_all(&ctx),
    ] {
        decisions.extend(kind.into_iter().map(|d| withhold_not_tracked(&ctx, d)));
    }
    decisions.extend(linear_issues);
    decisions
}
