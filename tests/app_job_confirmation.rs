//! Seam 2: every Job confirmation obtains a new survey round (#104).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use den::{
    app::{
        Effect, Event, Key,
        view_model::{LaunchSheet, LaunchStatus, Overlay},
    },
    config::Config,
    domain::{LinearSourceKind, Observation, Source, SourceKind, SourceState},
    ports::{LinearSurvey, SurveyFailure},
};
use support::{
    build::{ME, ObservationBuilder, now, pr},
    harness::{Harness, config, config_with_linear},
};

fn observation() -> ObservationBuilder {
    ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .changes_requested()
                .unresolved_threads(1),
        )
}

fn opened(observed: Observation) -> Harness {
    opened_with_config(observed, config(&["octo"]))
}

fn opened_with_config(observed: Observation, mut config: Config) -> Harness {
    let initial_linear = linear_answer(
        &config
            .linear
            .iter()
            .map(|w| w.owner.as_str())
            .collect::<Vec<_>>(),
    );
    config.main_clone_root = Some("/home/me/dev".into());
    let mut h = Harness::new(Ok(config));
    h.workspace.add_clone(
        "/home/me/dev/app",
        &[("origin", "git@github.com:octo/app.git")],
    );
    h.workspace.set_remote_head(
        "/home/me/dev/app",
        "origin",
        "feature-7",
        "0000000000000000000000000000000000000007",
    );
    h.answer(Ok(observed));
    h.linear.push_answer(initial_linear);
    h.start();
    h.settle(Event::Key(Key::Char('c')));
    assert_eq!(sheet(&h).status, LaunchStatus::Ready);
    h
}

fn sheet(h: &Harness) -> &LaunchSheet {
    match &h.view.overlay {
        Some(Overlay::LaunchSheet(sheet)) => sheet,
        other => panic!("expected a launch sheet: {other:?}"),
    }
}

fn messages(h: &Harness) -> String {
    sheet(h)
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn launches(h: &Harness) -> usize {
    h.effects
        .iter()
        .filter(|e| matches!(e, Effect::Launch { .. } | Effect::Reopen { .. }))
        .count()
}

#[test]
fn unchanged_coding_job_reads_again_even_when_its_facts_are_brand_new() {
    let mut h = opened(observation().build());
    h.answer(Ok(observation().build()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(
        h.github.requests().len(),
        2,
        "confirmation must read even at age zero"
    );
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn changed_next_step_shows_the_new_plan_then_reads_again_on_reconfirmation() {
    let mut h = opened(observation().build());
    let changed = ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).draft())
        .build();
    h.answer(Ok(changed.clone()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert_eq!(sheet(&h).next_step, "Finish draft");
    assert!(messages(&h).contains("Next Step"), "{}", messages(&h));
    h.answer(Ok(changed));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(h.github.requests().len(), 3);
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn failed_confirmation_keeps_the_sheet_and_names_the_source_then_allows_retry() {
    let mut h = opened(observation().build());
    h.answer(Err(SurveyFailure::Interrupted {
        detail: "connection lost".into(),
    }));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert_eq!(sheet(&h).status, LaunchStatus::Ready);
    assert!(messages(&h).contains("GitHub"), "{}", messages(&h));
    assert!(messages(&h).contains("connection lost"), "{}", messages(&h));
    h.answer(Ok(observation().build()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn incomplete_required_details_launch_nothing_even_when_a_coding_step_remains() {
    let mut h = opened(observation().build());
    h.answer(Ok(observation()
        .repo_coverage(
            "octo/app",
            SourceKind::PullRequestDetails,
            SourceState::Failed {
                error: "review pages unavailable".into(),
            },
        )
        .build()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert!(
        messages(&h).contains("Pull Request details"),
        "{}",
        messages(&h)
    );
}

#[test]
fn cancelling_a_pending_confirmation_never_launches_when_its_answer_arrives() {
    let mut h = opened(observation().build());
    h.answer(Ok(observation().build()));
    let effects = h.key(Key::Enter);
    assert!(effects.iter().any(|e| matches!(e, Effect::Survey { .. })));
    assert_eq!(launches(&h), 0);
    h.settle(Event::Key(Key::Esc));
    for effect in effects {
        h.perform(&effect);
    }
    assert!(h.view.overlay.is_none());
    assert_eq!(launches(&h), 0);
}

#[test]
fn age_tracks_the_shown_plan_and_advances_only_after_a_successful_confirmation() {
    let old = now() - jiff::SignedDuration::from_mins(5);
    let mut observed = observation().build();
    observed.observed_at = old;
    let mut h = opened(observed);
    let age = |h: &Harness| {
        sheet(h)
            .fields
            .iter()
            .find(|f| f.label == "AGE")
            .unwrap()
            .value
            .clone()
    };
    assert!(age(&h).contains("5 min"), "{}", age(&h));
    h.answer(Err(SurveyFailure::Interrupted {
        detail: "offline".into(),
    }));
    h.settle(Event::Key(Key::Enter));
    assert!(age(&h).contains("5 min"));
    h.answer(Ok(observation().build()));
    h.settle(Event::Key(Key::Enter));
    assert!(age(&h).contains("just now"), "{}", age(&h));
}

fn linear_answer(owners: &[&str]) -> LinearSurvey {
    let mut answer = LinearSurvey::default();
    for owner in owners {
        answer
            .part
            .viewers
            .push(support::build::linear_viewer(owner, owner));
        for kind in [LinearSourceKind::Viewer, LinearSourceKind::AssignedIssues] {
            answer.coverage.record(
                Source::Owner {
                    owner: (*owner).into(),
                    kind: SourceKind::Linear(kind),
                },
                SourceState::Complete,
            );
        }
    }
    answer
}

#[test]
fn an_unchanged_merge_also_requires_its_own_read() {
    let observed = ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).approved().passing("ci"))
        .build();
    let mut h = opened(observed.clone());
    assert_eq!(sheet(&h).next_step, "Merge");
    h.answer(Ok(observed));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(h.github.requests().len(), 2);
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn a_new_coding_head_requires_reconfirmation_even_when_the_prompt_is_unchanged() {
    let mut h = opened(observation().build());
    let head = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let changed = ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).changes_requested().head(head))
        .build();
    h.answer(Ok(changed.clone()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert!(
        messages(&h).contains("head commit changed"),
        "{}",
        messages(&h)
    );
    h.workspace
        .set_remote_head("/home/me/dev/app", "origin", "feature-7", head);
    h.answer(Ok(changed));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn missing_coverage_is_not_a_successful_confirmation() {
    let mut h = opened(observation().build());
    let mut missing = observation().build();
    missing.coverage = Default::default();
    h.answer(Ok(missing));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert!(messages(&h).contains("not read"), "{}", messages(&h));
}

#[test]
fn workflow_prs_require_current_linear_context_and_can_retry_a_failure() {
    let mut h = opened_with_config(
        observation().build(),
        config_with_linear(&["octo"], &[("octo", "octo")]),
    );
    let mut failed = linear_answer(&["octo"]);
    failed.coverage.record(
        Source::Owner {
            owner: "octo".into(),
            kind: SourceKind::Linear(LinearSourceKind::AssignedIssues),
        },
        SourceState::Failed {
            error: "attachments unavailable".into(),
        },
    );
    h.answer(Ok(observation().build()));
    h.linear.push_answer(failed);
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert!(messages(&h).contains("Linear"), "{}", messages(&h));
    assert!(
        messages(&h).contains("attachments unavailable"),
        "{}",
        messages(&h)
    );
    h.answer(Ok(observation().build()));
    h.linear.push_answer(linear_answer(&["octo"]));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn an_unrelated_workflows_failed_reads_do_not_block_a_github_only_job() {
    let observed = observation().fully_read_owner("acme").build();
    let mut h = opened_with_config(
        observed.clone(),
        config_with_linear(&["octo", "acme"], &[("acme", "acme")]),
    );
    h.answer(Ok(observed));
    h.linear.push_answer(LinearSurvey::default());
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 1, "{}", messages(&h));
}

#[test]
fn workflow_latest_review_truncation_also_blocks_a_coding_job() {
    let mut h = opened_with_config(
        observation().build(),
        config_with_linear(&["octo"], &[("octo", "octo")]),
    );
    h.answer(Ok(ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .changes_requested()
                .latest_reviews_truncated(),
        )
        .build()));
    h.linear.push_answer(linear_answer(&["octo"]));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 0);
    assert!(messages(&h).contains("latest reviews"), "{}", messages(&h));
}

#[test]
fn a_fresh_repo_result_does_not_inherit_the_age_of_other_carried_repos() {
    let mut old = observation().build();
    old.observed_at = now() - jiff::SignedDuration::from_mins(5);
    let mut h = opened(old);
    h.answer(Ok(observation()
        .owner_coverage(
            "octo",
            SourceKind::Repos,
            SourceState::Failed {
                error: "other repos unread".into(),
            },
        )
        .repo_coverage("octo/app", SourceKind::Repos, SourceState::Complete)
        .repo_coverage("octo/app", SourceKind::PullRequests, SourceState::Complete)
        .build()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 1, "{}", messages(&h));
    assert!(
        sheet(&h)
            .fields
            .iter()
            .any(|f| f.label == "AGE" && f.value.starts_with("just now"))
    );
}

#[test]
fn a_previously_offered_head_cannot_override_a_newer_confirmation_read() {
    let mut h = opened(observation().build());
    let offered = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    h.workspace
        .set_remote_head("/home/me/dev/app", "origin", "feature-7", offered);
    h.answer(Ok(observation().build()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(sheet(&h).status, LaunchStatus::HeadMoved);
    assert_eq!(
        launches(&h),
        1,
        "the executor refused before workspace effects"
    );
    let newest = "cccccccccccccccccccccccccccccccccccccccc";
    let mut fresh = observation().build();
    fresh.pull_requests[0].head_commit = newest.into();
    fresh.pull_requests[0].details.as_mut().unwrap().head_commit = Some(newest.into());
    h.answer(Ok(fresh.clone()));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(
        launches(&h),
        1,
        "an old head must not override the new plan"
    );
    assert!(
        messages(&h).contains("head commit changed"),
        "{}",
        messages(&h)
    );
    h.workspace
        .set_remote_head("/home/me/dev/app", "origin", "feature-7", newest);
    h.answer(Ok(fresh));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(launches(&h), 2);
    assert_eq!(sheet(&h).status, LaunchStatus::Launched);
}
