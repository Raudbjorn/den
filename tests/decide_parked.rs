//! Seam 1, parked Linear Issues (#74, spec 0004 stories 64–65): a Linear
//! Issue in one of its Workflow's `parked_states` has no Next Step, is
//! Waiting On nobody, and says "parked in <state>". The rule comes after the
//! Landing Group rules and before Implement and Start, so a parked issue
//! whose group could land still shows Land.

// Test code: helpers outside #[test] fns may fail loudly too (clippy.toml covers only #[test]).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use den::{
    decide::{Decision, decide},
    domain::{
        LinearWorkflowPolicy, NextStep, Observation, Policies, ReviewPolicy, StartPolicy, Viewers,
        WaitingOn,
        facts::{LinearStateKind, PullRequestState, ReviewVerdict},
    },
};
use support::build::{ME, ObservationBuilder, PrBuilder, linear_issue, now, pr};

const PAUSED: &str = "Paused";
const RELEASE: &str = "Ready for Release";

/// acme's Linear Workflow: review rules, start team TEAM, release state
/// "Ready for Release", and the parked state "Paused".
fn acme() -> Policies {
    Policies::default().with(
        "acme",
        LinearWorkflowPolicy {
            start: StartPolicy {
                teams: vec!["TEAM".to_owned()],
                include_backlog: false,
                active_cycle_only: false,
            },
            review: Some(ReviewPolicy {
                exact_head_approval: true,
                comment_reviews_need_rereview: true,
                reviewers: Vec::new(),
            }),
            release_state: Some(RELEASE.to_owned()),
            parked_states: vec![PAUSED.to_owned()],
            ..LinearWorkflowPolicy::default()
        },
    )
}

fn acme_owner() -> ObservationBuilder {
    ObservationBuilder::new()
        .fully_read_owner("acme")
        .repo("acme/api")
        .linear_viewer("acme", "acme")
}

/// A PR of mine that would Merge under acme's workflow.
fn ready(repo: &str, number: u64) -> PrBuilder {
    pr(repo, number)
        .author(ME)
        .passing("ci")
        .approved()
        .review_at_head("alice", ReviewVerdict::Approved)
}

fn decide_all(observation: &Observation, policies: &Policies) -> Vec<Decision> {
    decide(observation, &Viewers::of(observation), policies, now())
}

fn linear<'d>(decisions: &'d [Decision], identifier: &str) -> &'d Decision {
    decisions
        .iter()
        .find(|d| d.item.identifier.as_deref() == Some(identifier))
        .unwrap_or_else(|| panic!("no Decision for {identifier}: {decisions:#?}"))
}

fn assert_parked(issue: &Decision, state: &str) {
    assert_eq!(issue.next_step, None, "{issue:#?}");
    assert_eq!(issue.waiting_on, WaitingOn::Nobody, "{issue:#?}");
    assert!(
        !issue.unattributed,
        "nobody owes a parked issue anything: {issue:#?}"
    );
    assert_eq!(
        issue.explanation.no_step_reason.as_deref(),
        Some(format!("parked in {state}").as_str()),
        "{issue:#?}"
    );
}

/// Acceptance: an assigned Linear Issue without a PR in a parked state rests;
/// the same issue outside a parked state is Implement, as before. State names
/// compare without case, as the release state's do.
#[test]
fn an_assigned_issue_in_a_parked_state_rests_and_outside_it_is_implement() {
    let observation = acme_owner()
        .linear_issue(
            linear_issue("acme", "id-1", "TEAM-1").state(PAUSED, LinearStateKind::Started),
        )
        .linear_issue(
            linear_issue("acme", "id-2", "TEAM-2").state("paused", LinearStateKind::Started),
        )
        .linear_issue(
            linear_issue("acme", "id-3", "TEAM-3").state("In Progress", LinearStateKind::Started),
        )
        .build();
    let decisions = decide_all(&observation, &acme());

    assert_parked(linear(&decisions, "TEAM-1"), PAUSED);
    assert_parked(linear(&decisions, "TEAM-2"), "paused");
    let working = linear(&decisions, "TEAM-3");
    assert_eq!(working.next_step, Some(NextStep::Implement), "{working:#?}");
    assert_eq!(working.waiting_on, WaitingOn::Me);
}

/// The rule comes before Start too: an unassigned issue the workflow offers,
/// in a parked state, isn't offered to anyone.
#[test]
fn an_offered_issue_in_a_parked_state_is_not_started() {
    let observation = acme_owner()
        .linear_issue(
            linear_issue("acme", "id-1", "TEAM-1")
                .unassigned()
                .state(PAUSED, LinearStateKind::Unstarted),
        )
        .linear_issue(linear_issue("acme", "id-2", "TEAM-2").up_for_grabs())
        .build();
    let decisions = decide_all(&observation, &acme());

    assert_parked(linear(&decisions, "TEAM-1"), PAUSED);
    assert_eq!(
        linear(&decisions, "TEAM-2").next_step,
        Some(NextStep::Start)
    );
}

/// Acceptance: the Landing Group rules come first, so a parked issue whose
/// group could land is Land.
#[test]
fn a_parked_issue_whose_group_could_land_is_land() {
    let observation = acme_owner()
        .pull_request(ready("acme/api", 1))
        .linear_issue(
            linear_issue("acme", "id-1", "TEAM-1")
                .state(PAUSED, LinearStateKind::Started)
                .attached("acme/api", 1),
        )
        .build();
    let decisions = decide_all(&observation, &acme());

    let issue = linear(&decisions, "TEAM-1");
    assert_eq!(issue.next_step, Some(NextStep::Land), "{issue:#?}");
}

/// Mark for release is a Landing Group rule too, so it also comes first.
#[test]
fn a_parked_issue_whose_member_merged_is_mark_for_release() {
    let observation = acme_owner()
        .member_state("acme/api", 1, PullRequestState::Merged { merged_at: None })
        .linear_issue(
            linear_issue("acme", "id-1", "TEAM-1")
                .state(PAUSED, LinearStateKind::Started)
                .attached("acme/api", 1),
        )
        .build();
    let decisions = decide_all(&observation, &acme());

    let issue = linear(&decisions, "TEAM-1");
    assert_eq!(
        issue.next_step,
        Some(NextStep::MarkForRelease),
        "{issue:#?}"
    );
}
