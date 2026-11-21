//! Seam 2: resolution comments survive the sheet and reach the Job verbatim.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use den::{
    app::{
        Event, Key,
        view_model::{LaunchSheet, LaunchStatus, Overlay},
    },
    domain::{NextStep, facts::ReviewVerdict},
    handoff::prompts::{self, PromptKind, Prompts},
};
use std::path::Path;
use support::{
    build::{ME, ObservationBuilder, PrBuilder, pr},
    harness::{Harness, config},
};

const CLONE: &str = "/home/me/dev/app";
const HEAD: &str = "0000000000000000000000000000000000000007";
const REVIEWED: &str = "2026-11-10T10:00:00Z";
const ANSWERED: &str = "2026-11-11T10:00:00Z";

fn ready() -> PrBuilder {
    pr("octo/app", 7).author(ME).approved().passing("ci")
}

fn started(pr: PrBuilder, prompts: Prompts) -> Harness {
    let mut cfg = config(&["octo"]);
    cfg.main_clone_root = Some("/home/me/dev".into());
    cfg.legacy_marker_prefixes = vec!["old".into()];
    let mut h = Harness::new(Ok(cfg));
    h.app = h.app.with_launch_settings(Ok(prompts), None);
    h.workspace
        .add_clone(CLONE, &[("origin", "https://github.com/octo/app.git")]);
    h.workspace
        .set_remote_head(CLONE, "origin", "feature-7", HEAD);
    h.workspace
        .host_pull_head("https://github.com/octo/app", 7, HEAD);
    h.answer(Ok(ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(pr)
        .build()));
    h.start();
    h.settle(Event::Key(Key::Char('c')));
    h
}

fn sheet(h: &Harness) -> &LaunchSheet {
    match &h.view.overlay {
        Some(Overlay::LaunchSheet(sheet)) => sheet,
        other => panic!("no sheet: {other:?}"),
    }
}

#[test]
fn merge_publishes_every_points_fields_and_only_the_viewers_summaries_verbatim() {
    let pr = ready()
        .review_body(100, "alice", ReviewVerdict::Commented, REVIEWED, true)
        .review_body(200, "bob", ReviewVerdict::Commented, REVIEWED, true)
        .thread("T_1", "carol", true)
        .comment(1, ME, ANSWERED, "<!-- den:point 100.1 fixed abc1234 -->\nFixed *the flag*\n<!-- den:point 100.2 declined -->\nKept compatibility\n<!-- den:point 100.3 follow-up -->\nTracked separately\n<!-- den:point 100.4 answered -->\nExplained the choice\n<!-- old:review-notes:200:addressed -->\nLEGACY-TEXT-MUST-NOT-APPEAR")
        .comment(2, "mallory", ANSWERED, "<!-- den:point 100.1 fixed bad1234 -->\nFOREIGN-TEXT-MUST-NOT-APPEAR");
    let mut h = started(pr, Prompts::default());
    assert_eq!(
        sheet(&h).status,
        LaunchStatus::Ready,
        "{:?}",
        sheet(&h).messages
    );
    let prompt = sheet(&h).prompt.as_ref().unwrap().text.clone();
    assert!(
        prompt.contains("## Review resolutions for octo/app#7\n\n"),
        "{prompt}"
    );
    assert!(prompt.contains("[review 100\\.1](https://github.com/octo/app/pull/7#pullrequestreview-100) by alice: fixed; commit abc1234; Fixed \\*the flag\\*"), "{prompt}");
    for text in [
        "review 100\\.2",
        "declined; Kept compatibility",
        "follow-up; Tracked separately",
        "answered; Explained the choice",
        "[review 200]",
        "by bob: answered",
        "[thread T\\_1]",
        "by carol: resolved",
        "#issuecomment-1",
        "verbatim",
        "before gh pr merge",
        "--body-file",
    ] {
        assert!(prompt.contains(text), "missing {text}: {prompt}");
    }
    assert_eq!(
        prompt
            .lines()
            .filter(|line| line.starts_with("- ["))
            .count(),
        6
    );
    assert!(!prompt.contains("FOREIGN-TEXT"));
    assert!(!prompt.contains("LEGACY-TEXT"));
    h.settle(Event::Key(Key::Enter));
    assert_eq!(
        sheet(&h).status,
        LaunchStatus::Launched,
        "{:?}",
        sheet(&h).messages
    );
    assert_eq!(h.launcher.windows()[0].prompt, prompt);
}

#[test]
fn a_merge_without_points_still_has_an_explicit_resolution_comment() {
    let mut h = started(ready(), Prompts::default());
    let prompt = sheet(&h).prompt.as_ref().unwrap().text.clone();
    assert!(
        prompt.contains("No Review Points were observed."),
        "{prompt}"
    );
    h.settle(Event::Key(Key::Enter));
    assert_eq!(h.launcher.windows()[0].prompt, prompt);
}

#[test]
fn missing_resolutions_disables_only_its_template_with_the_file_and_line() {
    for (kind, template) in [
        (NextStep::Merge, "Merge {url}"),
        (NextStep::Land, "Land {members}"),
    ] {
        let text = format!(
            "# user template\n{} = {template:?}\n",
            prompts::step_key(kind)
        );
        let prompts = prompts::parse(Path::new("/tmp/den-test/prompts.toml"), &text).unwrap();
        let error = prompts
            .unusable(kind)
            .expect("must require resolutions")
            .to_string();
        assert!(
            error.contains("/tmp/den-test/prompts.toml, line 2"),
            "{error}"
        );
        assert!(error.contains("{resolutions}"), "{error}");
        for other in PromptKind::all().filter(|other| *other != PromptKind::Step(kind)) {
            assert!(prompts.unusable(other).is_none(), "{other:?}");
        }
    }
    let error = prompts::parse(Path::new("prompts.toml"), "fix_ci = \"{resolutions}\"")
        .unwrap_err()
        .to_string();
    assert!(error.contains("merge and land"), "{error}");
}

#[test]
fn oversized_resolutions_refuse_launch_instead_of_truncating_the_comment() {
    let mut pr = ready().review_body(100, "alice", ReviewVerdict::Commented, REVIEWED, true);
    let markers = (1..=40)
        .map(|n| format!("<!-- den:point 100.{n} answered -->\n{}", "x".repeat(200)))
        .collect::<Vec<_>>()
        .join("\n");
    pr = pr.comment(1, ME, ANSWERED, &markers);
    let mut h = started(pr, Prompts::default());
    assert_eq!(sheet(&h).status, LaunchStatus::Refused);
    assert!(
        sheet(&h)
            .messages
            .iter()
            .any(|m| m.text.contains("longer than 8000")),
        "{:?}",
        sheet(&h).messages
    );
    h.settle(Event::Key(Key::Enter));
    assert!(h.launcher.windows().is_empty());
    assert!(h.workspace.calls().is_empty());
}

#[test]
fn changed_resolution_summary_requires_confirmation_again_without_a_head_change() {
    let reviewed = |summary: &str| {
        ready()
            .review_body(100, "alice", ReviewVerdict::Commented, REVIEWED, true)
            .comment(
                1,
                ME,
                ANSWERED,
                &format!("<!-- den:point 100.1 answered -->\n{summary}"),
            )
    };
    let mut h = started(reviewed("Original answer"), Prompts::default());
    h.settle(Event::Key(Key::Esc));
    let survey = h.key(Key::Char('r'));
    h.answer(Ok(ObservationBuilder::new()
        .fully_read_owner("octo")
        .repo("octo/app")
        .pull_request(reviewed("Updated answer"))
        .build()));
    h.settle(Event::Key(Key::Char('c')));
    for effect in &survey {
        h.perform(effect);
    }
    h.settle(Event::Key(Key::Enter));
    assert!(h.launcher.windows().is_empty());
    let asked = sheet(&h);
    assert_eq!(asked.status, LaunchStatus::Ready);
    assert!(
        asked
            .prompt
            .as_ref()
            .unwrap()
            .text
            .contains("Updated answer")
    );
    assert!(
        asked.messages.iter().any(|m| m.text.contains("prompt")),
        "{:?}",
        asked.messages
    );
    h.settle(Event::Key(Key::Enter));
    assert_eq!(h.launcher.windows().len(), 1);
}
