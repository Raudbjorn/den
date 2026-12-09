//! Seam 2: Live Jobs (#14). den recognises the Jobs it launched: each recorded
//! Job's worktree is present, missing or unknown; the list and detail mark it;
//! `c` on a Live Job asks "open existing or start fresh?"; an unknown state is
//! explained and never relaunched silently; nothing is ever deleted.

// Test code: helpers outside #[test] fns may fail loudly too (clippy.toml covers only #[test]).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use den::{
    app::{
        Effect, Event, Key, SteeringId,
        view_model::{
            JobActivity, JobActivityLine, JobMarker, LaunchSheet, LaunchStatus, Overlay, ViewModel,
        },
    },
    config::Config,
    domain::{
        NextStep, RepoId, SourceKind, SourceState, WorkItemId,
        facts::{LinkKind, LinkedPrState, PullRequestRef, PullRequestState, ReviewVerdict},
    },
    handoff::{
        BranchStart, JobCheck, LaunchPlan, SessionActivity, SessionStart, WindowCommand,
        WorktreeState, live::infer_outcomes,
    },
    jobs::{
        JobKey, JobOutcome, JobOutcomeKind, JobRecord, JobStoreError, JobSubject, LandedMember,
        LandingGroupSubject,
    },
    launcher::{KittyLauncher, LaunchEnvironment, kitty_unavailable_notice_with},
    palette::OXIDE_TRUECOLOR,
    ports::{KittyWindow, LaunchError, Ports, TerminalControl, perform},
    ui::{Theme, frame},
};
use raudbjorn_tui::profile::{ColorProfile, GlyphProfile, TerminalProfile};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use support::{
    build::{ME, ObservationBuilder, issue, now, pr},
    fakes::{FakeGitHub, FakeTerminalControl, WorkspaceCall, ports},
    ground_rules::{coding_rules, quoted},
    harness::Harness,
};

const ROOT: &str = "/home/me/dev";
const CLONE: &str = "/home/me/dev/app";
const WORKTREES: &str = "/home/me/dev/app/.claude/worktrees";
/// `pr()` gives PR n the head branch `feature-<n>` at the commit n in hex.
const HEAD_7: &str = "0000000000000000000000000000000000000007";
const SESSION_7: &str = "app-pr7-address-review";

fn worktree(n: u64) -> String {
    format!("{WORKTREES}/feature-{n}")
}

fn item(n: u64) -> WorkItemId {
    WorkItemId::PullRequest {
        repo: RepoId::new("octo", "app"),
        number: n,
    }
}

fn job(n: u64) -> JobRecord {
    JobRecord {
        subject: JobSubject::GitHub(item(n)),
        next_step: NextStep::AddressReview,
        target: RepoId::new("octo", "app"),
        main_clone: CLONE.into(),
        worktree: worktree(n).into(),
        branch: format!("feature-{n}"),
        session: format!("app-pr{n}-address-review"),
        launched_at: now(),
        permission_mode: None,
        outcome: None,
    }
}

/// octo/app with PRs 7, 8, 9 and 10, each Waiting On me to Address review.
fn observation() -> ObservationBuilder {
    let mut builder = ObservationBuilder::new().owner("octo").repo("octo/app");
    for n in 7..=10 {
        builder = builder.pull_request(pr("octo/app", n).author(ME).changes_requested());
    }
    builder
}

/// A harness with a Main Clone of octo/app (remote `upstream`); `arrange`
/// sets up Jobs and worktrees before den starts.
fn harness_with(arrange: impl FnOnce(&Harness)) -> Harness {
    harness_observing(observation(), arrange)
}

/// [`harness_with`], surveying `observed` instead.
fn harness_observing(observed: ObservationBuilder, arrange: impl FnOnce(&Harness)) -> Harness {
    let config = Config {
        owners: vec!["octo".to_owned()],
        main_clone_root: Some(PathBuf::from(ROOT)),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: Vec::new(),
    };
    let mut harness = Harness::new(Ok(config));
    harness
        .workspace
        .add_clone(CLONE, &[("upstream", "git@github.com:octo/app.git")]);
    for n in 7..=10 {
        harness.workspace.set_remote_head(
            CLONE,
            "upstream",
            &format!("feature-{n}"),
            &format!("{n:040x}"),
        );
    }
    arrange(&harness);
    harness.answer(Ok(observed.build()));
    harness.start();
    harness
}

/// A Live Job for PR `n`: recorded, its folder there, registered with git on
/// its branch (which the Job made and committed to).
fn live_job(harness: &Harness, n: u64) {
    harness.jobs.holding(job(n));
    worktree_in_use(harness, n);
}

/// PR `n`'s Job worktree: its folder there, registered with git on its branch
/// (which the Job made and committed to).
fn worktree_in_use(harness: &Harness, n: u64) {
    harness.workspace.add_existing(&worktree(n));
    harness
        .workspace
        .register_worktree(CLONE, &worktree(n), Some(&format!("feature-{n}")));
    harness.workspace.set_local_branch(
        CLONE,
        &format!("feature-{n}"),
        "2222222222222222222222222222222222222222",
    );
}

fn select(harness: &mut Harness, n: u64) {
    let target = item(n);
    let index = harness
        .view
        .list
        .rows
        .iter()
        .position(|r| r.id == target)
        .unwrap_or_else(|| panic!("PR {n} is listed"));
    let current = harness.view.list.selected.unwrap_or(0);
    let key = if index >= current { Key::Down } else { Key::Up };
    for _ in 0..index.abs_diff(current) {
        harness.key(key);
    }
    assert_eq!(harness.view.list.selected, Some(index));
}

fn press(harness: &mut Harness, key: Key) {
    harness.settle(Event::Key(key));
}

fn sheet(harness: &Harness) -> &LaunchSheet {
    match &harness.view.overlay {
        Some(Overlay::LaunchSheet(sheet)) => sheet,
        other => panic!("no launch sheet: {other:?}"),
    }
}

fn messages(sheet: &LaunchSheet) -> String {
    sheet
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn field<'a>(sheet: &'a LaunchSheet, label: &str) -> (&'a str, Option<&'a str>) {
    let field = sheet
        .fields
        .iter()
        .find(|f| f.label == label)
        .unwrap_or_else(|| panic!("no {label} field: {:?}", sheet.fields));
    (field.value.as_str(), field.note.as_deref())
}

fn hints(view: &ViewModel) -> Vec<String> {
    view.footer
        .hints
        .iter()
        .map(|k| format!("{} {}", k.key, k.label))
        .collect()
}

fn marker(view: &ViewModel, n: u64) -> Option<JobMarker> {
    let target = item(n);
    view.list
        .rows
        .iter()
        .find(|r| r.id == target)
        .expect("listed")
        .job
}

fn launch_plans(harness: &Harness) -> Vec<LaunchPlan> {
    harness
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::Launch { plan, .. } => Some((**plan).clone()),
            _ => None,
        })
        .collect()
}

fn launches_or_reopens(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::Launch { .. } | Effect::Reopen { .. }))
        .count()
}

#[test]
fn present_missing_and_unknown_worktrees_each_show_in_the_list_and_the_detail() {
    let harness = &mut harness_with(|h| {
        live_job(h, 7);
        // PR 8's Job: its worktree is gone and git has nothing registered.
        h.jobs.holding(job(8));
        // PR 9's Job: git has its worktree locked.
        live_job(h, 9);
        h.workspace.flag_worktree(CLONE, &worktree(9), true, false);
        // PR 10 has no Job.
    });
    assert!(
        harness
            .effects
            .iter()
            .any(|e| matches!(e, Effect::CheckJobs)),
        "den checks the Jobs at start"
    );

    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
    assert_eq!(marker(&harness.view, 8), Some(JobMarker::Missing));
    assert_eq!(marker(&harness.view, 9), Some(JobMarker::Unknown));
    assert_eq!(marker(&harness.view, 10), None);

    let detail = |harness: &mut Harness, n: u64| {
        select(harness, n);
        harness
            .view
            .detail
            .content
            .as_ref()
            .expect("a selection")
            .job
            .clone()
    };
    let live = detail(harness, 7).expect("PR 7 has a Job");
    assert_eq!(live.marker, JobMarker::Live);
    assert!(live.summary.starts_with("Live Job"), "{}", live.summary);
    assert_eq!(
        live.lines,
        [
            worktree(7),
            format!("session {SESSION_7}, launched 2026-11-19 12:00 UTC"),
            "branch feature-7".to_owned(),
        ]
    );
    let gone = detail(harness, 8).expect("PR 8 has a Job");
    assert_eq!(gone.marker, JobMarker::Missing);
    assert!(gone.summary.contains("gone"), "{}", gone.summary);
    let unknown = detail(harness, 9).expect("PR 9 has a Job");
    assert_eq!(unknown.marker, JobMarker::Unknown);
    assert!(
        unknown.summary.contains("unknown") && unknown.summary.contains("locked"),
        "{}",
        unknown.summary
    );
    assert!(detail(harness, 10).is_none());
}

#[test]
fn each_way_den_cannot_inspect_a_worktree_is_unknown_never_missing() {
    let harness = harness_with(|h| {
        // Prunable: registered, but git says its folder is gone.
        h.jobs.holding(job(7));
        h.workspace
            .register_worktree(CLONE, &worktree(7), Some("feature-7"));
        h.workspace.flag_worktree(CLONE, &worktree(7), false, true);
        // The folder exists but git has no worktree registered there.
        h.jobs.holding(job(8));
        h.workspace.add_existing(&worktree(8));
        // The path can't be inspected.
        h.jobs.holding(job(9));
        h.workspace.make_unknown(&worktree(9), "permission denied");
        // A record pointing at the Main Clone itself, not a Job's worktree.
        h.jobs.holding(JobRecord {
            worktree: CLONE.into(),
            ..job(10)
        });
    });
    for n in 7..=10 {
        assert_eq!(marker(&harness.view, n), Some(JobMarker::Unknown), "PR {n}");
    }
}

#[test]
fn a_failed_worktree_listing_makes_an_existing_worktree_unknown() {
    let harness = harness_with(|h| {
        live_job(h, 7);
        h.workspace.fail("worktree-list", "git timed out after 30s");
    });
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Unknown));
}

#[test]
fn c_on_a_live_job_asks_open_existing_or_start_fresh_and_launches_nothing_by_itself() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);

    press(&mut harness, Key::Char('c'));
    let asked = sheet(&harness).clone();
    assert_eq!(asked.status, LaunchStatus::LiveJob, "{}", messages(&asked));
    assert_eq!(
        asked.headline,
        "This Work Item has a Live Job: open existing or start fresh?"
    );
    assert_eq!(
        field(&asked, "JOB"),
        (
            worktree(7).as_str(),
            Some("present: it exists and git has it registered")
        )
    );
    assert_eq!(field(&asked, "SESSION").0, SESSION_7);
    assert_eq!(
        hints(&harness.view),
        [
            "o open existing",
            "w focus",
            "s steer",
            "f start fresh",
            "esc cancel"
        ]
    );

    // Enter is not an answer: nothing launches.
    let effects = harness.key(Key::Enter);
    assert_eq!(launches_or_reopens(&effects), 0);
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);
    assert!(launch_plans(&harness).is_empty());
    assert!(harness.workspace.calls().is_empty());
}

#[test]
fn open_existing_resumes_the_recorded_session_in_the_existing_worktree_with_a_warning() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));

    press(&mut harness, Key::Char('o'));
    let ready = sheet(&harness).clone();
    assert_eq!(
        ready.status,
        LaunchStatus::ReopenReady,
        "{}",
        messages(&ready)
    );
    assert_eq!(field(&ready, "WORKTREE").0, worktree(7));
    assert_eq!(field(&ready, "SESSION").0, SESSION_7);
    assert!(ready.prompt.is_none(), "a resumed session takes no prompt");
    assert_eq!(
        ready.command.as_deref(),
        Some(
            format!(
                "kitty --detach --hold --directory /home/me/dev/app/.claude/worktrees/feature-7 claude --append-system-prompt {} --resume app-pr7-address-review",
                quoted(&coding_rules("octo/app#7"))
            )
            .as_str()
        ),
        // Since #71 a resumed session gets its Ground Rules again, the same
        // as at launch (ADR-0008).
    );
    assert!(
        messages(&ready).contains(
            "If the Job's original window is still open, both windows will write to the same conversation."
        ),
        "{}",
        messages(&ready)
    );
    assert_eq!(hints(&harness.view), ["⏎ open", "esc cancel"]);

    press(&mut harness, Key::Enter);

    assert_eq!(
        harness.launcher.windows(),
        [WindowCommand {
            directory: worktree(7).into(),
            session: SESSION_7.to_owned(),
            prompt: String::new(),
            start: SessionStart::Resume,
            permission_mode: None,
            setting_sources: den::handoff::SettingSources::All,
            // No Linear Workflow configured: nothing to remove (#70).
            removed_env: Vec::new(),
            ground_rules: support::ground_rules::coding_rules("octo/app#7"),
        }]
    );
    // Nothing fetched, no worktree added, no new Job recorded, nothing deleted.
    assert!(harness.workspace.calls().is_empty());
    assert_eq!(harness.jobs.records(), [job(7)]);
    assert!(launch_plans(&harness).is_empty());
    let done = sheet(&harness);
    assert_eq!(done.status, LaunchStatus::Reopened, "{}", messages(done));
    assert!(
        messages(done).contains("opened a kitty window resuming session app-pr7-address-review"),
        "{}",
        messages(done)
    );
}

#[test]
fn reopening_rechecks_project_settings_when_a_survey_changes_the_viewer() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    let survey = harness.key(Key::Char('r'));
    harness.answer(Ok(observation().viewer("alice").build()));
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('o'));
    assert_eq!(sheet(&harness).status, LaunchStatus::ReopenReady);
    assert!(
        !sheet(&harness)
            .command
            .as_ref()
            .unwrap()
            .contains("--setting-sources")
    );

    for effect in &survey {
        harness.perform(effect);
    }
    press(&mut harness, Key::Enter);

    // The old viewer trusted this PR; the new viewer must confirm the restricted command.
    assert!(harness.launcher.windows().is_empty());
    let ready = sheet(&harness);
    assert_eq!(ready.status, LaunchStatus::ReopenReady);
    assert!(messages(ready).contains("project settings changed"));
    assert!(field(ready, "PROJECT SETTINGS").0.starts_with("off"));
    assert!(
        ready
            .command
            .as_ref()
            .unwrap()
            // Since #71 the Ground Rules sit between them (ADR-0008).
            .contains("--setting-sources user --append-system-prompt ")
    );

    press(&mut harness, Key::Enter);
    assert_eq!(harness.launcher.windows().len(), 1);
    assert_eq!(
        harness.launcher.windows()[0].setting_sources,
        den::handoff::SettingSources::UserOnly
    );
    assert!(harness.workspace.calls().is_empty());
    assert_eq!(harness.jobs.records(), [job(7)]);
}

#[test]
fn open_existing_outside_kitty_copies_the_resume_command() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        h.launcher.outside_kitty();
    });
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('o'));
    press(&mut harness, Key::Enter);
    assert_eq!(
        harness.launcher.clipboard(),
        // Since #71 the resume line carries the Ground Rules (ADR-0008).
        [format!(
            "cd /home/me/dev/app/.claude/worktrees/feature-7 && claude --append-system-prompt {} --resume app-pr7-address-review",
            quoted(&coding_rules("octo/app#7"))
        )]
    );
    assert!(harness.launcher.windows().is_empty());
}

#[test]
fn open_existing_refuses_when_the_worktree_vanished_after_the_sheet_asked() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('o'));
    harness.workspace.remove_existing(&worktree(7));

    press(&mut harness, Key::Enter);
    let refused = sheet(&harness);
    assert_eq!(
        refused.status,
        LaunchStatus::Refused,
        "{}",
        messages(refused)
    );
    assert!(
        messages(refused).contains("is not a Live Job's any more"),
        "{}",
        messages(refused)
    );
    assert!(harness.launcher.windows().is_empty());
}

#[test]
fn open_existing_never_targets_the_main_clone_directory() {
    // A record (hand-edited, or from a bug) whose worktree is the Main Clone.
    let mut harness = harness_with(|h| {
        h.jobs.holding(JobRecord {
            worktree: CLONE.into(),
            ..job(7)
        });
    });
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    let sheet_now = sheet(&harness).clone();
    // Not a Live Job: there is no "open existing" to choose.
    assert_eq!(sheet_now.status, LaunchStatus::JobUnknown);
    assert!(
        field(&sheet_now, "JOB")
            .1
            .is_some_and(|n| n.contains("isn't inside /home/me/dev/app/.claude/worktrees")),
        "{:?}",
        sheet_now.fields
    );
    for key in [Key::Char('o'), Key::Enter] {
        let effects = harness.key(key);
        assert_eq!(launches_or_reopens(&effects), 0, "{key:?}");
    }
    assert!(harness.launcher.windows().is_empty());
    assert!(harness.launcher.clipboard().is_empty());
}

#[test]
fn start_fresh_plans_a_distinct_worktree_branch_and_session_and_leaves_the_old_one() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));

    press(&mut harness, Key::Char('f'));
    let ready = sheet(&harness).clone();
    assert_eq!(ready.status, LaunchStatus::Ready, "{}", messages(&ready));
    let fresh_worktree = format!("{WORKTREES}/feature-7-2");
    assert_eq!(
        field(&ready, "WORKTREE"),
        (fresh_worktree.as_str(), Some("free"))
    );
    assert_eq!(
        field(&ready, "BRANCH"),
        ("feature-7-2", Some("new, tracking upstream/feature-7"))
    );
    assert_eq!(field(&ready, "SESSION").0, "app-pr7-address-review-2");
    assert!(
        messages(&ready).contains(&format!(
            "Starting fresh: the Live Job's worktree {} is left as it is.",
            worktree(7)
        )),
        "{}",
        messages(&ready)
    );

    press(&mut harness, Key::Enter);
    let plans = launch_plans(&harness);
    assert_eq!(plans.len(), 1, "{plans:?}");
    let plan = &plans[0];
    assert_eq!(plan.worktree, PathBuf::from(&fresh_worktree));
    assert_eq!(plan.branch.name, "feature-7-2");
    assert_eq!(
        plan.branch.start,
        BranchStart::New {
            tracking: "upstream/feature-7".to_owned()
        }
    );
    assert_eq!(plan.base.commit, HEAD_7);
    // Only the new worktree was touched.
    let touched: Vec<PathBuf> = harness
        .workspace
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            WorkspaceCall::AddWorktree { add, .. } => Some(add.path),
            // A clone makes a folder too: it would count as touched.
            WorkspaceCall::Clone { into, .. } => Some(into),
            WorkspaceCall::Fetch { .. } => None,
        })
        .collect();
    assert_eq!(touched, [PathBuf::from(&fresh_worktree)]);
    assert_eq!(sheet(&harness).status, LaunchStatus::Launched);
    assert_eq!(harness.jobs.records().len(), 2);
    // Both Jobs are Live now; the list still marks the Work Item.
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
}

#[test]
fn start_fresh_on_a_pr_ends_the_prompt_with_how_to_push_back_to_the_prs_branch() {
    // Decision c: the fresh Job's branch is `feature-7-2`, tracking
    // `upstream/feature-7`; a plain `git push` would refuse (push.default
    // simple), so the prompt's last line says how to push to the PR.
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('f'));
    let ready = sheet(&harness).clone();
    assert_eq!(ready.status, LaunchStatus::Ready, "{}", messages(&ready));
    let push_line = "Push with: git push upstream HEAD:feature-7";
    let shown = ready.prompt.as_ref().expect("a prompt").text.clone();
    assert!(shown.ends_with(push_line), "{shown}");

    press(&mut harness, Key::Enter);
    let plans = launch_plans(&harness);
    assert_eq!(plans.len(), 1, "{plans:?}");
    assert_eq!(
        plans[0].prompt,
        format!("/gh-resolve https://github.com/octo/app/pull/7 {push_line}")
    );
    assert!(plans[0].command.contains(push_line), "{}", plans[0].command);
}

#[test]
fn a_plain_launch_on_the_prs_own_branch_has_no_push_line() {
    // Without a fresh start the Job is on `feature-7` itself: `git push` works.
    let mut harness = harness_with(|_| {});
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    let ready = sheet(&harness).clone();
    assert_eq!(ready.status, LaunchStatus::Ready, "{}", messages(&ready));
    let shown = ready.prompt.as_ref().expect("a prompt").text.clone();
    assert!(!shown.contains("Push with"), "{shown}");
}

#[test]
fn start_fresh_skips_suffixes_another_job_or_worktree_already_uses() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        // An earlier fresh start, its worktree gone, still holds `-2` in the records.
        h.jobs.holding(JobRecord {
            worktree: format!("{WORKTREES}/feature-7-2").into(),
            branch: "feature-7-2".to_owned(),
            ..job(7)
        });
        // Something registered as `-3`.
        h.workspace
            .register_worktree(CLONE, &format!("{WORKTREES}/feature-7-3"), None);
    });
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('f'));
    assert_eq!(
        field(sheet(&harness), "WORKTREE").0,
        format!("{WORKTREES}/feature-7-4")
    );
}

#[test]
fn an_unknown_worktree_is_explained_offers_no_deletion_and_never_relaunches_silently() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        h.workspace.flag_worktree(CLONE, &worktree(7), true, false);
    });
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));

    let explained = sheet(&harness).clone();
    assert_eq!(explained.status, LaunchStatus::JobUnknown);
    assert_eq!(
        explained.headline,
        "den can't tell whether this Work Item's Job still has its worktree"
    );
    assert_eq!(
        field(&explained, "JOB"),
        (
            worktree(7).as_str(),
            Some("unknown: git has the worktree locked")
        )
    );
    // The only choices: start fresh on purpose, or cancel. No deletion, no reopen.
    assert_eq!(hints(&harness.view), ["f start fresh", "esc cancel"]);
    assert!(
        messages(&explained).contains("won't treat it as gone, won't delete it"),
        "{}",
        messages(&explained)
    );
    for key in [Key::Enter, Key::Char('o'), Key::Char('d'), Key::Char('x')] {
        let effects = harness.key(key);
        assert_eq!(launches_or_reopens(&effects), 0, "{key:?}");
        assert_eq!(sheet(&harness).status, LaunchStatus::JobUnknown, "{key:?}");
    }
    assert!(harness.workspace.calls().is_empty());
    assert!(harness.launcher.windows().is_empty());

    // Asked explicitly: a fresh start beside it.
    press(&mut harness, Key::Char('f'));
    assert_eq!(sheet(&harness).status, LaunchStatus::Ready);
    assert_eq!(
        field(sheet(&harness), "WORKTREE").0,
        format!("{WORKTREES}/feature-7-2")
    );
}

/// octo/app with PR 7 waiting for its checks: no rule matches, so it has no
/// Next Step (spec, "Next Step rules").
fn waiting_for_checks() -> ObservationBuilder {
    ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).pending("ci"))
}

#[test]
fn a_live_job_stays_reopenable_while_its_pr_has_no_next_step() {
    let mut harness = harness_observing(waiting_for_checks(), |h| live_job(h, 7));
    select(&mut harness, 7);
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));

    press(&mut harness, Key::Char('c'));
    let asked = sheet(&harness).clone();
    assert_eq!(asked.next_step, "none");
    assert_eq!(asked.status, LaunchStatus::LiveJob, "{}", messages(&asked));
    assert_eq!(
        asked.headline,
        "This Work Item has a Live Job: open existing?"
    );
    assert_eq!(field(&asked, "SESSION").0, SESSION_7);
    // A fresh launch needs a Next Step, so `f` is not offered, and the sheet says why.
    assert_eq!(
        hints(&harness.view),
        ["o open existing", "w focus", "s steer", "esc cancel"]
    );
    assert!(
        messages(&asked)
            .contains("Starting fresh isn't possible: this Work Item has no Next Step to hand off"),
        "{}",
        messages(&asked)
    );

    // `f` anyway: refused with the reason, and the question stays open.
    let effects = harness.key(Key::Char('f'));
    assert_eq!(launches_or_reopens(&effects), 0);
    let still = sheet(&harness).clone();
    assert_eq!(still.status, LaunchStatus::LiveJob);
    assert!(
        messages(&still).contains("can't start fresh: this Work Item has no Next Step"),
        "{}",
        messages(&still)
    );

    press(&mut harness, Key::Char('o'));
    assert_eq!(sheet(&harness).status, LaunchStatus::ReopenReady);
    press(&mut harness, Key::Enter);
    assert_eq!(
        harness.launcher.windows(),
        [WindowCommand {
            directory: worktree(7).into(),
            session: SESSION_7.to_owned(),
            prompt: String::new(),
            start: SessionStart::Resume,
            permission_mode: None,
            setting_sources: den::handoff::SettingSources::All,
            // No Linear Workflow configured: nothing to remove (#70).
            removed_env: Vec::new(),
            ground_rules: support::ground_rules::coding_rules("octo/app#7"),
        }]
    );
    assert_eq!(sheet(&harness).status, LaunchStatus::Reopened);
    // Nothing fetched or added, no new Job recorded.
    assert!(harness.workspace.calls().is_empty());
    assert_eq!(harness.jobs.records(), [job(7)]);
}

/// Reopening a Live Job whose fresh launch is refused inspects the Work Item
/// asked about, as surveyed, not as the Job recorded it: the request belongs
/// to the sheet's item, whatever the Job's subject is (a Landing Group's Job
/// covers its members, #40).
#[test]
fn a_reopen_inspection_is_for_the_work_item_asked_about() {
    let observed = ObservationBuilder::new()
        .owner("OCTO")
        .repo("OCTO/App")
        .pull_request(pr("OCTO/App", 7).author(ME).pending("ci"));
    let mut harness = harness_observing(observed, |h| live_job(h, 7));
    let effects = harness.send(Event::Key(Key::Char('c')));
    let Some(Effect::InspectLaunch { request, .. }) = effects
        .into_iter()
        .find(|e| matches!(e, Effect::InspectLaunch { .. }))
    else {
        panic!("c on a Live Job inspects it");
    };
    assert_eq!(
        request.item,
        WorkItemId::PullRequest {
            repo: RepoId::new("OCTO", "App"),
            number: 7,
        }
    );
    assert_eq!(request.worktree_name, "feature-7");
}

#[test]
fn without_a_next_step_a_job_that_is_no_longer_live_is_refused_as_before() {
    let mut harness = harness_observing(waiting_for_checks(), |h| live_job(h, 7));
    select(&mut harness, 7);
    // The worktree goes after den last checked the Jobs: the sheet's own
    // inspection finds it missing, so only the fresh launch's refusal is left.
    harness.workspace.remove_existing(&worktree(7));

    press(&mut harness, Key::Char('c'));
    let refused = sheet(&harness);
    assert_eq!(
        refused.status,
        LaunchStatus::Refused,
        "{}",
        messages(refused)
    );
    assert!(
        messages(refused).contains("this Work Item has no Next Step to hand off"),
        "{}",
        messages(refused)
    );
    assert!(harness.launcher.windows().is_empty());
    assert!(harness.workspace.calls().is_empty());
}

#[test]
fn a_job_whose_worktree_is_gone_launches_as_usual() {
    let mut harness = harness_with(|h| h.jobs.holding(job(7)));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    let ready = sheet(&harness);
    assert_eq!(ready.status, LaunchStatus::Ready, "{}", messages(ready));
    assert_eq!(
        field(ready, "WORKTREE"),
        (worktree(7).as_str(), Some("free"))
    );
    assert_eq!(field(ready, "SESSION").0, SESSION_7);
}

#[test]
fn a_launch_marks_its_work_item_live_once_the_jobs_are_checked_again() {
    let mut harness = harness_with(|_| {});
    select(&mut harness, 7);
    assert_eq!(marker(&harness.view, 7), None);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Enter);
    assert_eq!(sheet(&harness).status, LaunchStatus::Launched);
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
}

#[test]
fn the_live_job_marker_is_a_teal_glyph_before_the_title_and_unknown_is_amber() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        live_job(h, 9);
        h.workspace.flag_worktree(CLONE, &worktree(9), true, false);
    });
    let (cols, rows) = (160, 45);
    harness.send(Event::Resized { cols, rows });
    let theme = Theme::new(TerminalProfile::new(
        ColorProfile::TrueColor,
        GlyphProfile::Unicode,
    ))
    .expect("theme");
    let buffer = frame::render(&theme, &harness.view, cols, rows).expect("renders");
    // Only the list plate: the sidebar has glyphs of its own.
    let list = frame::regions(buffer.area, &harness.view.layout).list;
    let cell_of = |glyph: &str| {
        (list.top()..list.bottom())
            .flat_map(|y| (list.left()..list.right()).map(move |x| (x, y)))
            .find(|&(x, y)| buffer[(x, y)].symbol() == glyph)
            .unwrap_or_else(|| panic!("{glyph} is drawn:\n{}", frame::buffer_text(&buffer)))
    };
    assert_eq!(buffer[cell_of("●")].fg, OXIDE_TRUECOLOR.accent);
    assert_eq!(buffer[cell_of("◌")].fg, OXIDE_TRUECOLOR.warning);

    // ASCII and no colour still carry it, as a glyph.
    let mono = Theme::new(TerminalProfile::new(
        ColorProfile::NoColor,
        GlyphProfile::Ascii,
    ))
    .expect("theme");
    let text =
        frame::buffer_text(&frame::render(&mono, &harness.view, cols, rows).expect("renders"));
    let title_7 = &harness
        .view
        .list
        .rows
        .iter()
        .find(|r| r.id == item(7))
        .expect("listed")
        .title;
    assert!(text.contains(&format!("* {title_7}")), "{text}");
}

#[test]
fn fresh_push_instructions_preserve_shell_metacharacters_in_remote_and_branch() {
    for branch in [
        "fix/$USER",
        "fix/quote'",
        "fix/$(whoami)",
        "fix/semicolon;name",
        "fix/it's;$(printf-expanded)",
    ] {
        let remote = "up$stream";
        let observed = ObservationBuilder::new()
            .owner("octo")
            .repo("octo/app")
            .pull_request(
                pr("octo/app", 7)
                    .author(ME)
                    .changes_requested()
                    .head_ref(branch),
            );
        let mut harness = harness_observing(observed, |h| {
            h.workspace
                .add_clone(CLONE, &[(remote, "git@github.com:octo/app.git")]);
            h.workspace.set_remote_head(CLONE, remote, branch, HEAD_7);
            live_job(h, 7);
        });
        press(&mut harness, Key::Char('c'));
        press(&mut harness, Key::Char('f'));
        let ready = sheet(&harness);
        assert_eq!(ready.status, LaunchStatus::Ready, "{}", messages(ready));
        let prompt = &ready.prompt.as_ref().unwrap().text;
        let command = prompt.split_once("Push with: ").unwrap().1;
        // Parse the displayed instruction with a real shell, replacing git with an argv recorder.
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("git() {{ printf '%s\\n' \"$@\"; }}; {command}"))
            .env("USER", "unexpected-expansion")
            .output()
            .unwrap();
        assert!(output.status.success(), "{command}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("push\n{remote}\nHEAD:{branch}\n")
        );
    }
}

#[test]
fn repo_casing_changes_preserve_live_markers_and_reopening() {
    for no_next_step in [false, true] {
        let pr = pr("OCTO/App", 7).author(ME);
        let pr = if no_next_step {
            pr.pending("ci")
        } else {
            pr.changes_requested()
        };
        let observed = ObservationBuilder::new()
            .owner("OCTO")
            .repo("OCTO/App")
            .pull_request(pr);
        let mut harness = harness_observing(observed, |h| live_job(h, 7));
        assert_eq!(harness.view.list.rows[0].job, Some(JobMarker::Live));
        press(&mut harness, Key::Char('c'));
        assert_eq!(
            sheet(&harness).status,
            LaunchStatus::LiveJob,
            "{}",
            messages(sheet(&harness))
        );
        press(&mut harness, Key::Char('o'));
        press(&mut harness, Key::Enter);
        assert_eq!(sheet(&harness).status, LaunchStatus::Reopened);
        assert_eq!(harness.launcher.windows()[0].session, SESSION_7);
        assert!(harness.workspace.calls().is_empty());
    }
}

#[test]
fn rejected_inspections_launches_and_reopens_leave_the_pending_state() {
    for reopen in [false, true] {
        let mut harness = harness_with(|h| {
            if reopen {
                live_job(h, 7);
            }
        });
        select(&mut harness, 7);
        let effects = harness.send(Event::Key(Key::Char('c')));
        let inspect = effects
            .into_iter()
            .find(|e| matches!(e, Effect::InspectLaunch { .. }))
            .unwrap();
        assert_eq!(sheet(&harness).status, LaunchStatus::Inspecting);
        harness.send(Event::EffectRejected {
            effect: Box::new(inspect),
            reason: "worker busy".into(),
        });
        assert_eq!(sheet(&harness).status, LaunchStatus::Refused);
        assert!(messages(sheet(&harness)).contains("worker busy"));
        press(&mut harness, Key::Esc);
        press(&mut harness, Key::Char('c'));
        if reopen {
            press(&mut harness, Key::Char('o'));
        }
        let effects = harness.send(Event::Key(Key::Enter));
        let launch = effects
            .into_iter()
            .find(|e| matches!(e, Effect::Launch { .. } | Effect::Reopen { .. }))
            .unwrap();
        harness.send(Event::EffectRejected {
            effect: Box::new(launch),
            reason: "worker stopped".into(),
        });
        assert_eq!(sheet(&harness).status, LaunchStatus::Refused);
        assert!(messages(sheet(&harness)).contains("worker stopped"));
        assert!(harness.launcher.windows().is_empty());
        assert!(harness.workspace.calls().is_empty());
        press(&mut harness, Key::Esc);
        press(&mut harness, Key::Char('c'));
        assert_eq!(
            sheet(&harness).status,
            if reopen {
                LaunchStatus::LiveJob
            } else {
                LaunchStatus::Ready
            }
        );
    }
}

#[test]
fn repo_casing_does_not_create_a_collision_but_branch_casing_still_does() {
    use den::handoff::{JobCheck, WorktreeState, live, names};
    let mut recorded = job(7);
    recorded.subject = JobSubject::GitHub(WorkItemId::Branch {
        repo: RepoId::new("octo", "app"),
        name: "Feature".into(),
    });
    let checks = [JobCheck {
        job: recorded.clone(),
        state: WorktreeState::Present,
        activity: None,
    }];
    for (name, same) in [("Feature", true), ("feature", false)] {
        let current = WorkItemId::Branch {
            repo: RepoId::new("OCTO", "App"),
            name: name.into(),
        };
        assert_eq!(live::most_telling(&checks, &current).is_some(), same);
        let free = names::free_worktree_name(
            "feature-7",
            &PathBuf::from(CLONE),
            &current,
            false,
            &[recorded.clone()],
        )
        .unwrap();
        assert_eq!(free.name, if same { "feature-7" } else { "feature-7-2" });
    }
}

#[test]
fn casing_changes_keep_only_the_latest_record_for_each_job_worktree() {
    let harness = harness_with(|h| live_job(h, 7));
    let old = job(7);
    let mut latest = old.clone();
    latest.subject = JobSubject::GitHub(WorkItemId::PullRequest {
        repo: RepoId::new("OCTO", "App"),
        number: 7,
    });
    latest.session = "newer-session".into();
    let checked = den::handoff::live::check_jobs(
        &[old, latest.clone()],
        harness.workspace.as_ref(),
        std::time::Duration::from_secs(1),
    );
    assert_eq!(checked.checks.len(), 1);
    assert_eq!(checked.checks[0].job, latest);
}

/// The Job records milestone 1 wrote (`tests/fixtures/milestone-1/jobs.json`,
/// format 1), as today's store loads them.
fn milestone_1_records() -> Vec<JobRecord> {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(den::jobs::JOBS_FILE);
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/milestone-1/jobs.json"),
        &path,
    )
    .unwrap();
    den::ports::JobStore::load(&den::jobs::FileJobStore::new(path)).unwrap()
}

#[test]
fn a_job_milestone_1_recorded_is_still_recognised_as_a_live_job() {
    let records = milestone_1_records();
    // The fixture's PR Job was recorded with exactly `job(7)`'s values.
    assert_eq!(records[0], job(7));
    let mut harness = harness_with(|h| {
        for record in records {
            h.jobs.holding(record);
        }
        worktree_in_use(h, 7);
    });
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
    assert_eq!(marker(&harness.view, 8), None);

    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    let asked = sheet(&harness);
    assert_eq!(asked.status, LaunchStatus::LiveJob, "{}", messages(asked));
}

// ---- #80: a Live Job's session running or idle (display only) ----

fn activity(view: &ViewModel, n: u64) -> Option<JobActivity> {
    let target = item(n);
    view.list
        .rows
        .iter()
        .find(|r| r.id == target)
        .expect("listed")
        .job_activity
}

/// The detail's line on PR `n`'s Job session, once it is selected.
fn activity_line(harness: &mut Harness, n: u64) -> Option<JobActivityLine> {
    select(harness, n);
    harness
        .view
        .detail
        .content
        .as_ref()
        .expect("a detail")
        .job
        .as_ref()
        .expect("a Job section")
        .activity
        .clone()
}

/// A `claude` process for `session`, as den starts one.
const CLAUDE: &str = "/opt/claude-code/bin/claude";

#[test]
fn live_jobs_show_running_or_idle_in_the_list_and_the_detail() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        live_job(h, 8);
        // PR 9's Job: recorded, its worktree gone.
        h.jobs.holding(job(9));
        h.workspace.set_processes(&[
            &[
                CLAUDE,
                "-n",
                SESSION_7,
                "/gh-resolve https://github.com/octo/app/pull/7",
            ],
            // Claude Desktop is a `claude` too, without a session flag.
            &["/usr/lib/claude-desktop/claude", "--type=renderer"],
            // Another program naming PR 8's session is not its Claude Code.
            &["vim", "-n", "app-pr8-address-review"],
        ]);
    });

    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
    assert_eq!(activity(&harness.view, 7), Some(JobActivity::Running));
    assert_eq!(marker(&harness.view, 8), Some(JobMarker::Live));
    assert_eq!(activity(&harness.view, 8), Some(JobActivity::Idle));
    assert_eq!(marker(&harness.view, 9), Some(JobMarker::Missing));
    assert_eq!(activity(&harness.view, 9), None, "only a Live Job has one");
    assert_eq!(activity(&harness.view, 10), None, "no Job");

    assert_eq!(
        activity_line(&mut harness, 7),
        Some(JobActivityLine {
            activity: JobActivity::Running,
            text: format!("Session running: a local claude process has session {SESSION_7}"),
        })
    );
    assert_eq!(
        activity_line(&mut harness, 8),
        Some(JobActivityLine {
            activity: JobActivity::Idle,
            text: "Session idle: no local claude process has session app-pr8-address-review; it finished or stopped".to_owned(),
        })
    );
}

#[test]
fn a_reopened_session_resumed_by_name_is_running() {
    let harness = harness_with(|h| {
        live_job(h, 7);
        h.workspace.set_processes(&[&[
            "claude",
            "--permission-mode",
            "manual",
            "--resume",
            SESSION_7,
        ]]);
    });
    assert_eq!(activity(&harness.view, 7), Some(JobActivity::Running));
}

#[test]
fn an_unreadable_process_list_is_unknown_and_the_job_stays_live() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        h.workspace
            .processes_unreadable("can't list /proc: permission denied");
    });
    assert_eq!(marker(&harness.view, 7), Some(JobMarker::Live));
    assert_eq!(activity(&harness.view, 7), Some(JobActivity::Unknown));
    assert_eq!(
        activity_line(&mut harness, 7),
        Some(JobActivityLine {
            activity: JobActivity::Unknown,
            text: "Running or idle: unknown, den couldn't read the local processes: can't list /proc: permission denied".to_owned(),
        })
    );
}

#[test]
fn running_or_idle_never_changes_whether_a_launch_asks_about_the_live_job() {
    for processes in [
        // Idle: the session ended or crashed, but the worktree is still there.
        vec![],
        vec![[CLAUDE, "-n", SESSION_7]],
    ] {
        let mut harness = harness_with(|h| {
            live_job(h, 7);
            let argvs: Vec<&[&str]> = processes.iter().map(|p| p.as_slice()).collect();
            h.workspace.set_processes(&argvs);
        });
        select(&mut harness, 7);
        press(&mut harness, Key::Char('c'));
        let asked = sheet(&harness);
        assert_eq!(asked.status, LaunchStatus::LiveJob, "{}", messages(asked));
        assert!(launch_plans(&harness).is_empty());
        assert!(harness.workspace.calls().is_empty());
    }
}

#[test]
fn running_and_idle_live_jobs_are_teal_glyphs_of_their_own_before_the_title() {
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        live_job(h, 8);
        h.workspace.set_processes(&[&[CLAUDE, "-n", SESSION_7]]);
    });
    let (cols, rows) = (160, 45);
    harness.send(Event::Resized { cols, rows });
    let theme = Theme::new(TerminalProfile::new(
        ColorProfile::TrueColor,
        GlyphProfile::Unicode,
    ))
    .expect("theme");
    let buffer = frame::render(&theme, &harness.view, cols, rows).expect("renders");
    let list = frame::regions(buffer.area, &harness.view.layout).list;
    let cell_of = |glyph: &str| {
        (list.top()..list.bottom())
            .flat_map(|y| (list.left()..list.right()).map(move |x| (x, y)))
            .find(|&(x, y)| buffer[(x, y)].symbol() == glyph)
            .unwrap_or_else(|| panic!("{glyph} is drawn:\n{}", frame::buffer_text(&buffer)))
    };
    assert_eq!(buffer[cell_of("▸")].fg, OXIDE_TRUECOLOR.accent, "running");
    assert_eq!(buffer[cell_of("◐")].fg, OXIDE_TRUECOLOR.accent, "idle");

    let mono = Theme::new(TerminalProfile::new(
        ColorProfile::NoColor,
        GlyphProfile::Ascii,
    ))
    .expect("theme");
    let text =
        frame::buffer_text(&frame::render(&mono, &harness.view, cols, rows).expect("renders"));
    let title = |n: u64| {
        harness
            .view
            .list
            .rows
            .iter()
            .find(|r| r.id == item(n))
            .expect("listed")
            .title
            .clone()
    };
    assert!(text.contains(&format!("@ {}", title(7))), "{text}");
    assert!(text.contains(&format!(". {}", title(8))), "{text}");

    // The detail says it in words too.
    select(&mut harness, 7);
    let text =
        frame::buffer_text(&frame::render(&theme, &harness.view, cols, rows).expect("renders"));
    // The detail pane wraps the line; its start is on one row.
    assert!(text.contains("▸ Session running: a local claude"), "{text}");
}

// ---- JobOutcome inference and recording (format 6) ----

#[test]
fn infer_outcomes_handles_missing_unknown_merged_closed_needs_human_and_coverage() {
    let ts = now();
    let complete_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        // PR 7: still open, with a review point needing a human decision.
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                ),
        )
        // PR 8: still open (no merge evidence).
        .pull_request(pr("octo/app", 8).author(ME).changes_requested())
        // PR 9: absent from open PRs, observed merged via member_states.
        .member_state(
            "octo/app",
            9,
            PullRequestState::Merged {
                merged_at: Some(ts),
            },
        )
        // PR 10: absent from open PRs, explicitly observed closed via member_states.
        .member_state("octo/app", 10, PullRequestState::Closed)
        // PR 13: absent from open PRs, with NO state observation (None -> must not guess Closed).
        .build();

    let mut already_recorded = job(11);
    already_recorded.outcome = Some(JobOutcome {
        kind: JobOutcomeKind::Closed,
        recorded_at: ts,
        detail: None,
    });

    let checks = vec![
        // Present + Idle + NeedsDecision -> NeedsHuman.
        JobCheck {
            job: job(7),
            state: WorktreeState::Present,
            activity: Some(SessionActivity::Idle),
        },
        // Missing + complete coverage + open PR (no merge evidence) -> Abandoned.
        JobCheck {
            job: job(8),
            state: WorktreeState::Missing,
            activity: None,
        },
        // Missing + complete coverage + absent from open PRs + merged -> Merged.
        JobCheck {
            job: job(9),
            state: WorktreeState::Missing,
            activity: None,
        },
        // Missing + complete coverage + absent from open PRs + observed closed -> Closed.
        JobCheck {
            job: job(10),
            state: WorktreeState::Missing,
            activity: None,
        },
        // Missing + complete coverage + absent from open PRs + None observed state -> NOT recorded.
        JobCheck {
            job: job(13),
            state: WorktreeState::Missing,
            activity: None,
        },
        // Already has a terminal outcome -> skipped.
        JobCheck {
            job: already_recorded,
            state: WorktreeState::Missing,
            activity: None,
        },
        // Unknown worktree state -> skipped (never guess).
        JobCheck {
            job: job(12),
            state: WorktreeState::Unknown("git has the worktree locked".to_owned()),
            activity: None,
        },
    ];

    let inferred = infer_outcomes(&checks, &complete_obs, &[], ts);
    let kinds: Vec<(&str, JobOutcomeKind)> = inferred
        .iter()
        .map(|(key, outcome)| (key.session.as_str(), outcome.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("app-pr7-address-review", JobOutcomeKind::NeedsHuman),
            ("app-pr8-address-review", JobOutcomeKind::Abandoned),
            ("app-pr9-address-review", JobOutcomeKind::Merged),
            ("app-pr10-address-review", JobOutcomeKind::Closed),
        ]
    );
    assert!(inferred.iter().all(|(_, o)| o.recorded_at == ts));

    // Incomplete PullRequests coverage -> never infer outcomes even when
    // state evidence (open PR, NeedsDecision, merged/closed member states) is present.
    let incomplete_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                ),
        )
        .pull_request(pr("octo/app", 8).author(ME).changes_requested())
        .member_state(
            "octo/app",
            9,
            PullRequestState::Merged {
                merged_at: Some(ts),
            },
        )
        .member_state("octo/app", 10, PullRequestState::Closed)
        .owner_coverage(
            "octo",
            SourceKind::PullRequests,
            SourceState::Failed {
                error: "timeout".to_owned(),
            },
        )
        .build();
    let checks_under_incomplete = vec![
        JobCheck {
            job: job(7),
            state: WorktreeState::Present,
            activity: Some(SessionActivity::Idle),
        },
        JobCheck {
            job: job(8),
            state: WorktreeState::Missing,
            activity: None,
        },
        JobCheck {
            job: job(9),
            state: WorktreeState::Missing,
            activity: None,
        },
        JobCheck {
            job: job(10),
            state: WorktreeState::Missing,
            activity: None,
        },
    ];
    assert!(infer_outcomes(&checks_under_incomplete, &incomplete_obs, &[], ts).is_empty());
}

#[test]
fn infer_outcomes_requires_complete_review_points_and_fresh_issue_or_member_reads() {
    let ts = now();

    // 1. Truncated comments (`points.complete() == false`) block NeedsHuman.
    let truncated_points_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                )
                .comments_truncated(),
        )
        .build();
    assert!(
        infer_outcomes(
            &[JobCheck {
                job: job(7),
                state: WorktreeState::Present,
                activity: Some(SessionActivity::Idle),
            }],
            &truncated_points_obs,
            &[],
            ts,
        )
        .is_empty(),
        "incomplete review points must not emit NeedsHuman"
    );

    // 2. Retained Issue link (Closed or Open) when Issues coverage failed must
    // NOT finalize Closed or Abandoned; Merged (irreversible) still records.
    let failed_issues_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .issue(
            issue("octo/app", 1)
                .linked(
                    LinkKind::ClosingReference,
                    "octo/app",
                    8,
                    LinkedPrState::Open,
                )
                .linked(
                    LinkKind::ClosingReference,
                    "octo/app",
                    10,
                    LinkedPrState::Closed,
                )
                .linked(
                    LinkKind::ClosingReference,
                    "octo/app",
                    9,
                    LinkedPrState::Merged,
                ),
        )
        .owner_coverage(
            "octo",
            SourceKind::Issues,
            SourceState::Failed {
                error: "timeout".to_owned(),
            },
        )
        .build();
    let inferred_issues = infer_outcomes(
        &[
            JobCheck {
                job: job(8),
                state: WorktreeState::Missing,
                activity: None,
            },
            JobCheck {
                job: job(9),
                state: WorktreeState::Missing,
                activity: None,
            },
            JobCheck {
                job: job(10),
                state: WorktreeState::Missing,
                activity: None,
            },
        ],
        &failed_issues_obs,
        &[],
        ts,
    );
    let kinds: Vec<(&str, JobOutcomeKind)> = inferred_issues
        .iter()
        .map(|(k, o)| (k.session.as_str(), o.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![("app-pr9-address-review", JobOutcomeKind::Merged)]
    );

    // 3. Retained MemberStates Closed/Open when MemberStates coverage failed
    // must NOT finalize Closed or Abandoned.
    let failed_members_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .member_state("octo/app", 10, PullRequestState::Closed)
        .owner_coverage(
            "octo",
            SourceKind::MemberStates,
            SourceState::Failed {
                error: "rate limit".to_owned(),
            },
        )
        .build();
    assert!(
        infer_outcomes(
            &[JobCheck {
                job: job(10),
                state: WorktreeState::Missing,
                activity: None,
            }],
            &failed_members_obs,
            &[],
            ts,
        )
        .is_empty()
    );
}

#[test]
fn infer_outcomes_uses_configured_legacy_marker_prefixes_for_needs_human() {
    let ts = now();
    let obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- example-tool:review-notes:101:needs-decision -->\nPick A or B?",
                ),
        )
        .build();
    let checks = vec![JobCheck {
        job: job(7),
        state: WorktreeState::Present,
        activity: Some(SessionActivity::Idle),
    }];

    // Without the prefix configured, the legacy marker is ignored.
    assert!(infer_outcomes(&checks, &obs, &[], ts).is_empty());

    // With the legacy prefix configured, NeedsHuman is inferred.
    let prefixes = vec!["example-tool".to_owned()];
    let inferred = infer_outcomes(&checks, &obs, &prefixes, ts);
    assert_eq!(inferred.len(), 1);
    assert_eq!(inferred[0].0, JobKey::of(&job(7)));
    assert_eq!(inferred[0].1.kind, JobOutcomeKind::NeedsHuman);

    // End-to-end through App with legacy_marker_prefixes in Config.
    let config = Config {
        owners: vec!["octo".to_owned()],
        main_clone_root: Some(PathBuf::from(ROOT)),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: prefixes,
    };
    let mut harness = Harness::new(Ok(config));
    harness
        .workspace
        .add_clone(CLONE, &[("upstream", "git@github.com:octo/app.git")]);
    live_job(&harness, 7);
    harness.workspace.set_processes(&[]);
    harness.answer(Ok(obs));
    harness.start();

    let records = harness.jobs.records();
    assert_eq!(
        records
            .iter()
            .find(|r| r.session == SESSION_7)
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::NeedsHuman)
    );
}

#[test]
fn needs_human_outcome_updates_to_terminal_outcome_when_job_ends() {
    let needs_decision_obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                ),
        )
        .build();
    let mut harness = harness_observing(
        ObservationBuilder::new()
            .owner("octo")
            .repo("octo/app")
            .pull_request(
                pr("octo/app", 7)
                    .author(ME)
                    .review_body(
                        101,
                        "reviewer",
                        ReviewVerdict::Commented,
                        support::build::NOW,
                        true,
                    )
                    .comment(
                        201,
                        ME,
                        support::build::NOW,
                        "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                    ),
            ),
        |h| {
            live_job(h, 7);
            h.workspace.set_processes(&[]);
        },
    );
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == SESSION_7)
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::NeedsHuman)
    );

    // Repeating with the same state does not re-emit NeedsHuman.
    let before_same = harness.effects.len();
    harness.answer(Ok(needs_decision_obs));
    press(&mut harness, Key::Char('r'));
    assert!(
        !harness.effects[before_same..]
            .iter()
            .any(|e| matches!(e, Effect::RecordJobOutcome { .. })),
        "unchanged NeedsHuman must not be emitted again"
    );

    // Once the PR is merged and its worktree is gone, NeedsHuman transitions to Merged.
    harness.workspace.remove_existing(&worktree(7));
    harness.workspace.unregister_worktree(CLONE, &worktree(7));
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .issue(issue("octo/app", 1).linked(
            LinkKind::ClosingReference,
            "octo/app",
            7,
            LinkedPrState::Merged,
        ))
        .build()));
    press(&mut harness, Key::Char('r'));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == SESSION_7)
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Merged)
    );
}

#[test]
fn jobs_checked_with_observation_emits_record_job_outcome_and_persists_it() {
    let mut harness = harness_with(|h| {
        // PR 8's worktree is missing while PR 8 is open under complete coverage.
        h.jobs.holding(job(8));
        // PR 9's worktree is unknown (locked) -> never gets an outcome.
        live_job(h, 9);
        h.workspace.flag_worktree(CLONE, &worktree(9), true, false);
    });

    let recorded_effects: Vec<JobOutcomeKind> = harness
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::RecordJobOutcome { outcome, .. } => Some(outcome.kind),
            _ => None,
        })
        .collect();
    assert_eq!(recorded_effects, vec![JobOutcomeKind::Abandoned]);

    let records = harness.jobs.records();
    let pr8 = records
        .iter()
        .find(|r| r.session == "app-pr8-address-review");
    assert_eq!(
        pr8.and_then(|r| r.outcome.as_ref()).map(|o| o.kind),
        Some(JobOutcomeKind::Abandoned)
    );
    let pr9 = records
        .iter()
        .find(|r| r.session == "app-pr9-address-review");
    assert_eq!(pr9.and_then(|r| r.outcome.as_ref()), None);

    // A subsequent refresh does not re-emit RecordJobOutcome for the already-recorded Job.
    harness.answer(Ok(observation().build()));
    let before_second = harness.effects.len();
    press(&mut harness, Key::Char('r'));
    assert!(
        !harness.effects[before_second..]
            .iter()
            .any(|e| matches!(e, Effect::RecordJobOutcome { .. })),
        "already-recorded outcome must not be emitted again"
    );
}

#[test]
fn refresh_infers_outcomes_from_refreshed_facts_not_the_stale_observation() {
    // Start with PR 8 live and open.
    let mut harness = harness_with(|h| live_job(h, 8));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref()),
        None
    );

    // Before pressing `r`, PR 8's worktree is removed and GitHub has PR 8 merged.
    // During `r`, CheckJobs runs BEFORE the refresh Survey finishes; App must
    // wait for the refresh instead of marking PR 8 Abandoned from stale facts.
    harness.workspace.remove_existing(&worktree(8));
    harness.workspace.unregister_worktree(CLONE, &worktree(8));
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).changes_requested())
        .issue(issue("octo/app", 1).linked(
            LinkKind::ClosingReference,
            "octo/app",
            8,
            LinkedPrState::Merged,
        ))
        .build()));
    let before = harness.effects.len();
    press(&mut harness, Key::Char('r'));

    let emitted: Vec<JobOutcomeKind> = harness.effects[before..]
        .iter()
        .filter_map(|e| match e {
            Effect::RecordJobOutcome { outcome, .. } => Some(outcome.kind),
            _ => None,
        })
        .collect();
    assert_eq!(emitted, vec![JobOutcomeKind::Merged]);
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Merged)
    );
}

#[test]
fn restored_worktree_before_jobs_checked_is_not_marked_abandoned() {
    let mut harness = harness_with(|h| live_job(h, 8));

    // Worktree is missing when CheckJobs runs, capturing a Missing result.
    harness.workspace.remove_existing(&worktree(8));
    harness.workspace.unregister_worktree(CLONE, &worktree(8));
    let stale_check = den::handoff::live::check_jobs(
        &harness.jobs.records(),
        harness.workspace.as_ref(),
        std::time::Duration::from_secs(den::handoff::live::JOB_CHECK_BUDGET_SECS),
    );
    assert!(
        stale_check
            .checks
            .iter()
            .any(|c| c.job.session == "app-pr8-address-review"
                && c.state == WorktreeState::Missing)
    );

    // Worktree is restored BEFORE that earlier JobsChecked is handled.
    worktree_in_use(&harness, 8);
    let before = harness.effects.len();
    harness.settle(Event::JobsChecked {
        outcome: Ok(Box::new(stale_check)),
    });

    assert!(
        !harness.effects[before..]
            .iter()
            .any(|e| matches!(e, Effect::RecordJobOutcome { .. })),
        "restored worktree must not persist Abandoned: {:?}",
        &harness.effects[before..]
    );
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref()),
        None
    );
    assert_eq!(marker(&harness.view, 8), Some(JobMarker::Live));
}

#[test]
fn failed_reopen_does_not_mark_live_job_failed_while_fresh_launch_failure_routes_outcome() {
    // Reopening an existing Live Job when kitty fails shows the failure on the
    // sheet and MUST NOT emit RecordJobOutcome(Failed) onto the existing Job,
    // so a later Merged outcome still records cleanly.
    let mut harness = harness_with(|h| {
        live_job(h, 7);
        h.launcher.fail_window("kitty: cannot open display");
    });
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Char('o'));
    let before = harness.effects.len();
    press(&mut harness, Key::Enter);

    assert_eq!(sheet(&harness).status, LaunchStatus::Failed);
    assert!(
        messages(sheet(&harness)).contains("kitty: cannot open display"),
        "{}",
        messages(sheet(&harness))
    );
    assert!(
        !harness.effects[before..]
            .iter()
            .any(|e| matches!(e, Effect::RecordJobOutcome { .. })),
        "failed reopen must not record terminal Failed outcome: {:?}",
        &harness.effects[before..]
    );
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == SESSION_7)
            .and_then(|r| r.outcome.as_ref()),
        None
    );

    // Later, once PR 7 merges and its worktree is gone, Merged still records.
    press(&mut harness, Key::Esc);
    harness.workspace.remove_existing(&worktree(7));
    harness.workspace.unregister_worktree(CLONE, &worktree(7));
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .issue(issue("octo/app", 1).linked(
            LinkKind::ClosingReference,
            "octo/app",
            7,
            LinkedPrState::Merged,
        ))
        .build()));
    press(&mut harness, Key::Char('r'));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == SESSION_7)
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Merged)
    );

    // Fresh launch failure at OpenWindow persists a Failed JobRecord and is NOT
    // treated as a Live Job on subsequent `c` or in the list marker.
    let mut fresh = harness_with(|h| {
        h.launcher.fail_window("kitty: cannot open display");
    });
    select(&mut fresh, 8);
    press(&mut fresh, Key::Char('c'));
    press(&mut fresh, Key::Enter);
    assert_eq!(sheet(&fresh).status, LaunchStatus::Failed);
    let records = fresh.jobs.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(
        records[0].outcome.as_ref().map(|o| o.kind),
        Some(JobOutcomeKind::Failed)
    );
    assert!(
        records[0]
            .outcome
            .as_ref()
            .and_then(|o| o.detail.as_deref())
            .is_some_and(|d| d.contains("kitty: cannot open display")),
        "{:?}",
        records[0].outcome
    );
    assert_ne!(
        marker(&fresh.view, 8),
        Some(JobMarker::Live),
        "failed launch must not appear as a Live Job"
    );
    press(&mut fresh, Key::Esc);
    press(&mut fresh, Key::Char('c'));
    assert_ne!(
        sheet(&fresh).status,
        LaunchStatus::LiveJob,
        "subsequent `c` must not treat failed launch as a Live Job"
    );

    // Fresh launch failure at AddWorktree persists Failed and next `c` is Ready (not LiveJob).
    let mut add_fail = harness_with(|h| {
        h.workspace
            .fail("add_worktree", "fatal: could not create worktree");
    });
    select(&mut add_fail, 8);
    press(&mut add_fail, Key::Char('c'));
    press(&mut add_fail, Key::Enter);
    assert_eq!(sheet(&add_fail).status, LaunchStatus::Failed);
    let add_records = add_fail.jobs.records();
    assert_eq!(add_records.len(), 1, "{add_records:?}");
    assert_eq!(
        add_records[0].outcome.as_ref().map(|o| o.kind),
        Some(JobOutcomeKind::Failed)
    );
    press(&mut add_fail, Key::Esc);
    press(&mut add_fail, Key::Char('c'));
    assert_eq!(sheet(&add_fail).status, LaunchStatus::Ready);
}

#[test]
fn transient_update_outcome_failure_clears_dedup_and_retries_on_next_refresh() {
    let mut harness = harness_with(|h| {
        h.jobs.holding(job(8));
        h.jobs.fail_next_update_outcome(JobStoreError::Write {
            path: PathBuf::from("/tmp/jobs.json"),
            detail: "lock busy".to_owned(),
        });
    });
    // First attempt failed -> outcome not persisted yet.
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref()),
        None
    );

    // Next refresh retries recording the outcome now that the transient error cleared.
    harness.answer(Ok(observation().build()));
    press(&mut harness, Key::Char('r'));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Abandoned)
    );
}

#[test]
fn same_named_repos_from_different_owners_update_only_their_own_job_outcome()
-> Result<(), Box<dyn std::error::Error>> {
    let earlier: jiff::Timestamp = "2026-11-19T12:00:00Z".parse()?;
    let newer: jiff::Timestamp = "2026-11-19T13:00:00Z".parse()?;
    let alice_clone = "/home/me/dev/alice/app";
    let alice_wt = "/home/me/dev/alice/app/.claude/worktrees/feature-7";
    let bob_clone = "/home/me/dev/bob/app";
    let bob_wt = "/home/me/dev/bob/app/.claude/worktrees/feature-7";
    let shared_session = "app-pr7-address-review".to_owned();

    let alice_job = JobRecord {
        subject: JobSubject::GitHub(WorkItemId::PullRequest {
            repo: RepoId::new("alice", "app"),
            number: 7,
        }),
        next_step: NextStep::AddressReview,
        target: RepoId::new("alice", "app"),
        main_clone: alice_clone.into(),
        worktree: alice_wt.into(),
        branch: "feature-7".to_owned(),
        session: shared_session.clone(),
        launched_at: earlier,
        permission_mode: None,
        outcome: None,
    };
    let bob_job = JobRecord {
        subject: JobSubject::GitHub(WorkItemId::PullRequest {
            repo: RepoId::new("bob", "app"),
            number: 7,
        }),
        next_step: NextStep::AddressReview,
        target: RepoId::new("bob", "app"),
        main_clone: bob_clone.into(),
        worktree: bob_wt.into(),
        branch: "feature-7".to_owned(),
        session: shared_session,
        launched_at: newer,
        permission_mode: None,
        outcome: None,
    };

    let config = Config {
        owners: vec!["alice".to_owned(), "bob".to_owned()],
        main_clone_root: Some(PathBuf::from(ROOT)),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: Vec::new(),
    };
    let mut harness = Harness::new(Ok(config));
    harness
        .workspace
        .add_clone(alice_clone, &[("origin", "git@github.com:alice/app.git")]);
    harness
        .workspace
        .add_clone(bob_clone, &[("origin", "git@github.com:bob/app.git")]);
    // alice/app#7's worktree is missing; bob/app#7's worktree is live.
    harness.workspace.add_existing(bob_wt);
    harness
        .workspace
        .register_worktree(bob_clone, bob_wt, Some("feature-7"));
    harness.jobs.holding(alice_job);
    harness.jobs.holding(bob_job);

    let obs = ObservationBuilder::new()
        .owner("alice")
        .repo("alice/app")
        .pull_request(pr("alice/app", 7).author(ME).changes_requested())
        .owner("bob")
        .repo("bob/app")
        .pull_request(pr("bob/app", 7).author(ME).changes_requested())
        .build();
    harness.answer(Ok(obs));
    harness.start();

    let records = harness.jobs.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].target, RepoId::new("alice", "app"));
    assert_eq!(
        records[0].outcome.as_ref().map(|o| o.kind),
        Some(JobOutcomeKind::Abandoned)
    );
    assert_eq!(records[1].target, RepoId::new("bob", "app"));
    assert_eq!(records[1].outcome, None);
    Ok(())
}

#[test]
fn focus_failure_from_main_list_and_palette_shows_a_visible_notice()
-> Result<(), Box<dyn std::error::Error>> {
    // terminal_control is None (KITTY_LISTEN_ON unset): focusing from main list
    // and from the command palette must surface a visible header notice.
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);

    // 1. Main list `f`:
    press(&mut harness, Key::Char('f'));
    assert!(
        harness
            .view
            .header
            .status
            .contains("Kitty remote control is unavailable"),
        "main list focus failure must show in header.status: {}",
        harness.view.header.status
    );
    let theme = Theme::new(TerminalProfile::new(
        ColorProfile::TrueColor,
        GlyphProfile::Unicode,
    ))?;
    let rendered = frame::buffer_text(&frame::render(&theme, &harness.view, 140, 30)?);
    assert!(
        rendered.contains("Kitty remote control is unavailable"),
        "rendered frame must show focus failure notice:\n{rendered}"
    );
    // Next key clears the one-off notice.
    press(&mut harness, Key::Down);
    assert!(
        !harness
            .view
            .header
            .status
            .contains("Kitty remote control is unavailable"),
        "next key should clear notice: {}",
        harness.view.header.status
    );

    // 2. Focusing an item with no Live Job explains why on the header.
    select(&mut harness, 10);
    press(&mut harness, Key::Char('f'));
    assert!(
        harness.view.header.status.contains("No Live Job"),
        "expected No Live Job notice: {}",
        harness.view.header.status
    );

    // 3. Command palette `:` -> "focus" -> Enter on a Live Job when no window matches:
    let empty_control = Arc::new(FakeTerminalControl::with_windows(Vec::new()));
    let mut palette_harness = harness_with(|h| live_job(h, 7)).with_terminal_control(empty_control);
    select(&mut palette_harness, 7);
    press(&mut palette_harness, Key::Char(':'));
    for ch in "focus".chars() {
        press(&mut palette_harness, Key::Char(ch));
    }
    press(&mut palette_harness, Key::Enter);
    assert!(
        palette_harness
            .view
            .header
            .status
            .contains("No open Kitty window"),
        "palette focus failure must show in header.status: {}",
        palette_harness.view.header.status
    );
    Ok(())
}

// ---- Kitty remote control (Step 9) ----

#[test]
fn focus_live_job_window_from_live_job_sheet_main_list_and_palette() {
    let control = Arc::new(FakeTerminalControl::with_windows(vec![
        KittyWindow {
            id: 42,
            title: "claude pr7".to_owned(),
            is_focused: false,
            cwd: Some(worktree(7).into()),
            foreground_cmdlines: vec![vec!["claude".to_owned()]],
        },
        KittyWindow {
            id: 99,
            title: "other".to_owned(),
            is_focused: true,
            cwd: Some(PathBuf::from("/tmp/unrelated")),
            foreground_cmdlines: vec![vec!["zsh".to_owned()]],
        },
    ]));
    let mut harness = harness_with(|h| live_job(h, 7)).with_terminal_control(control.clone());
    select(&mut harness, 7);

    // 1. Inside SheetState::LiveJob, `w` focuses the matching Kitty window
    // (while `f` stays "start fresh").
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);
    let before = harness.effects.len();
    press(&mut harness, Key::Char('w'));
    assert!(
        harness.effects[before..].iter().any(|e| matches!(
            e,
            Effect::FocusJobWindow { session, worktree: wt }
                if session == SESSION_7 && wt == &PathBuf::from(worktree(7))
        )),
        "expected Effect::FocusJobWindow: {:?}",
        &harness.effects[before..]
    );
    assert_eq!(control.focused(), vec!["42"]);

    // 2. From the main list, `f` focuses the Live Job directly.
    press(&mut harness, Key::Esc);
    let before_main = harness.effects.len();
    press(&mut harness, Key::Char('f'));
    assert!(
        harness.effects[before_main..].iter().any(|e| matches!(
            e,
            Effect::FocusJobWindow { session, worktree: wt }
                if session == SESSION_7 && wt == &PathBuf::from(worktree(7))
        )),
        "expected Effect::FocusJobWindow from main list `f`"
    );
    assert_eq!(control.focused(), vec!["42", "42"]);

    // 3. Matching via foreground_cmdlines when cwd is absent, triggered from
    // the command palette (`:` -> "focus" -> Enter).
    control.set_windows(vec![KittyWindow {
        id: 77,
        title: "claude session".to_owned(),
        is_focused: false,
        cwd: None,
        foreground_cmdlines: vec![vec![
            "claude".to_owned(),
            "-n".to_owned(),
            SESSION_7.to_owned(),
        ]],
    }]);
    press(&mut harness, Key::Char(':'));
    for ch in "focus".chars() {
        press(&mut harness, Key::Char(ch));
    }
    press(&mut harness, Key::Enter);
    assert_eq!(control.focused(), vec!["42", "42", "77"]);
}

#[test]
fn kitty_remote_control_fails_closed_on_missing_or_stale_window_and_unset_control() {
    // 1. Stale/missing window id on FakeTerminalControl fails closed without sending text.
    let control = Arc::new(FakeTerminalControl::with_windows(vec![KittyWindow {
        id: 99,
        title: "unrelated".to_owned(),
        is_focused: true,
        cwd: Some(PathBuf::from("/tmp/other")),
        foreground_cmdlines: vec![vec!["bash".to_owned()]],
    }]));
    assert!(control.send_text("42", SESSION_7, "hello").is_err());
    assert!(control.focus_window("42").is_err());
    assert!(control.sent_text().is_empty());
    assert!(control.focused().is_empty());

    // 2. Effect::SendJobText fails closed with pre-delivery Event::SteeringFinished
    // and Effect::FocusJobWindow fails closed with Event::Notice when no window
    // matches, without touching unrelated window 99.
    let test_ports = Ports {
        terminal_control: Some(control.clone()),
        ..ports(Arc::new(FakeGitHub::default()), now())
    };
    let send_missing = perform(
        &Effect::SendJobText {
            id: SteeringId(1),
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "do not deliver".to_owned(),
        },
        &test_ports,
    );
    assert!(
        matches!(
            send_missing.as_slice(),
            [Event::SteeringFinished {
                id: SteeringId(1),
                error: Some(message),
                pre_delivery: true,
            }] if message.contains("No open Kitty window")
        ),
        "{send_missing:?}"
    );
    assert!(control.sent_text().is_empty());

    let focus_missing = perform(
        &Effect::FocusJobWindow {
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
        },
        &test_ports,
    );
    assert!(
        matches!(
            focus_missing.as_slice(),
            [Event::Notice { message }] if message.contains("No open Kitty window")
        ),
        "{focus_missing:?}"
    );
    assert!(control.focused().is_empty());

    // 3. A window matching only by cwd (no verified Claude session) is allowed
    // for FocusJobWindow, but REFUSED by SendJobText so unrelated shells are
    // never steered.
    control.set_windows(vec![KittyWindow {
        id: 42,
        title: "pr7".to_owned(),
        is_focused: false,
        cwd: Some(worktree(7).into()),
        foreground_cmdlines: vec![vec!["zsh".to_owned()]],
    }]);
    let send_cwd_only = perform(
        &Effect::SendJobText {
            id: SteeringId(2),
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "never steer shell".to_owned(),
        },
        &test_ports,
    );
    assert!(
        matches!(
            send_cwd_only.as_slice(),
            [Event::SteeringFinished {
                id: SteeringId(2),
                error: Some(message),
                pre_delivery: true,
            }] if message.contains("No open Kitty window")
        ),
        "{send_cwd_only:?}"
    );
    assert!(
        perform(
            &Effect::FocusJobWindow {
                session: SESSION_7.to_owned(),
                worktree: worktree(7).into(),
            },
            &test_ports,
        )
        .is_empty()
    );
    assert_eq!(control.focused(), vec!["42"]);

    // 4. When a window has a verified Claude session match, Effect::SendJobText
    // sends to that exact window.
    control.set_windows(vec![KittyWindow {
        id: 42,
        title: "pr7".to_owned(),
        is_focused: false,
        cwd: Some(worktree(7).into()),
        foreground_cmdlines: vec![vec![
            "claude".to_owned(),
            "-n".to_owned(),
            SESSION_7.to_owned(),
        ]],
    }]);
    let send_ok = perform(
        &Effect::SendJobText {
            id: SteeringId(3),
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "please check ci".to_owned(),
        },
        &test_ports,
    );
    assert_eq!(
        send_ok,
        vec![Event::SteeringFinished {
            id: SteeringId(3),
            error: None,
            pre_delivery: false,
        }]
    );
    assert_eq!(
        control.sent_text(),
        vec![("42".to_owned(), "please check ci".to_owned())]
    );
    // 4. When terminal_control is None (KITTY_LISTEN_ON unset), pressing `w` in
    // SheetState::LiveJob produces Event::Notice surfaced on the launch sheet.
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);
    press(&mut harness, Key::Char('w'));
    assert!(
        messages(sheet(&harness)).contains("Kitty remote control is unavailable"),
        "{}",
        messages(sheet(&harness))
    );
}

#[test]
fn focus_and_send_prefer_job_session_window_over_unrelated_window_in_same_worktree() {
    // Unrelated shell in the same worktree appears FIRST; the Job window
    // running SESSION_7 appears SECOND. Both focus and send must target 77, not 11.
    let control = Arc::new(FakeTerminalControl::with_windows(vec![
        KittyWindow {
            id: 11,
            title: "zsh".to_owned(),
            is_focused: true,
            cwd: Some(worktree(7).into()),
            foreground_cmdlines: vec![vec!["zsh".to_owned()]],
        },
        KittyWindow {
            id: 77,
            title: "claude pr7".to_owned(),
            is_focused: false,
            cwd: Some(worktree(7).into()),
            foreground_cmdlines: vec![vec![
                "claude".to_owned(),
                "-n".to_owned(),
                SESSION_7.to_owned(),
            ]],
        },
    ]));
    let mut harness = harness_with(|h| live_job(h, 7)).with_terminal_control(control.clone());
    select(&mut harness, 7);

    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);
    press(&mut harness, Key::Char('w'));
    assert_eq!(control.focused(), vec!["77"]);
}

#[test]
fn steer_live_job_from_live_job_sheet_emits_send_job_text_and_delivers_text() {
    let control = Arc::new(FakeTerminalControl::with_windows(vec![
        KittyWindow {
            id: 11,
            title: "unrelated shell".to_owned(),
            is_focused: false,
            cwd: Some(worktree(7).into()),
            foreground_cmdlines: vec![vec!["zsh".to_owned()]],
        },
        KittyWindow {
            id: 42,
            title: "claude pr7".to_owned(),
            is_focused: false,
            cwd: Some(worktree(7).into()),
            foreground_cmdlines: vec![vec![
                "claude".to_owned(),
                "-n".to_owned(),
                SESSION_7.to_owned(),
            ]],
        },
    ]));
    let mut harness = harness_with(|h| live_job(h, 7)).with_terminal_control(control.clone());
    select(&mut harness, 7);

    press(&mut harness, Key::Char('c'));
    let asked = sheet(&harness).clone();
    assert_eq!(asked.status, LaunchStatus::LiveJob);
    assert!(
        messages(&asked).contains("s steer:"),
        "LiveJob sheet should advertise `s` steer: {}",
        messages(&asked)
    );
    // Footer hints advertise open, focus, steer, start fresh, and cancel.
    assert_eq!(
        hints(&harness.view),
        [
            "o open existing",
            "w focus",
            "s steer",
            "f start fresh",
            "esc cancel"
        ]
    );

    // 1. Pressing `s` opens the steering prompt editor; `Esc` cancels without sending.
    press(&mut harness, Key::Char('s'));
    let editing = sheet(&harness).clone();
    assert!(editing.prompt.as_ref().is_some_and(|p| p.editing));
    for ch in "never send".chars() {
        press(&mut harness, Key::Char(ch));
    }
    press(&mut harness, Key::Esc);
    assert!(sheet(&harness).prompt.is_none());
    assert!(control.sent_text().is_empty());

    // 2. Pressing `s` then `Enter` with empty/blank text sends nothing and explains why.
    press(&mut harness, Key::Char('s'));
    press(&mut harness, Key::Char(' '));
    press(&mut harness, Key::Enter);
    assert!(control.sent_text().is_empty());
    assert!(
        messages(sheet(&harness)).contains("Nothing sent"),
        "{}",
        messages(sheet(&harness))
    );

    // 3. Pressing `s`, typing a steering prompt, and pressing `Enter` emits
    // Effect::SendJobText and delivers the text to the Job's session window (42, not 11).
    let before = harness.effects.len();
    press(&mut harness, Key::Char('s'));
    for ch in "please rerun clippy".chars() {
        press(&mut harness, Key::Char(ch));
    }
    press(&mut harness, Key::Enter);
    assert!(
        harness.effects[before..].iter().any(|e| matches!(
            e,
            Effect::SendJobText { session, worktree: wt, text, .. }
                if session == SESSION_7
                    && wt == &PathBuf::from(worktree(7))
                    && text == "please rerun clippy"
        )),
        "expected Effect::SendJobText: {:?}",
        &harness.effects[before..]
    );
    assert_eq!(
        control.sent_text(),
        vec![("42".to_owned(), "please rerun clippy".to_owned())]
    );
}

#[test]
fn kitty_notice_distinguishes_missing_kitty_binary_from_unset_listen_on_and_partial_paste() {
    // 1. When launcher reports kitty is not on PATH and terminal_control is None,
    // perform reports `not on PATH` rather than misleadingly claiming KITTY_LISTEN_ON is unset.
    let missing_kitty_launcher = Arc::new(KittyLauncher::new(LaunchEnvironment {
        in_kitty: true,
        kitty_listen_on: None,
        wayland: false,
        x11: false,
        path: vec![PathBuf::from("/nonexistent-den-kitty-path")],
    }));
    let ports_missing_bin = Ports {
        launcher: missing_kitty_launcher,
        terminal_control: None,
        ..ports(Arc::new(FakeGitHub::default()), now())
    };
    let events = perform(
        &Effect::SendJobText {
            id: SteeringId(10),
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "ping".to_owned(),
        },
        &ports_missing_bin,
    );
    assert!(
        matches!(
            events.as_slice(),
            [Event::SteeringFinished {
                id: SteeringId(10),
                error: Some(message),
                pre_delivery: true,
            }] if message.contains("not on PATH")
                && !message.contains("KITTY_LISTEN_ON is unset")
        ),
        "{events:?}"
    );

    // 2. Direct environment diagnosis distinguishes unset KITTY_LISTEN_ON from
    // set KITTY_LISTEN_ON without kitty on PATH.
    let unset = kitty_unavailable_notice_with(&den::handoff::WindowMode::Kitty, |_| None);
    assert!(
        unset.contains("KITTY_LISTEN_ON is unset") && !unset.contains("not on PATH"),
        "{unset}"
    );
    let no_bin = kitty_unavailable_notice_with(&den::handoff::WindowMode::Kitty, |k| match k {
        "KITTY_LISTEN_ON" => Some("unix:/tmp/kitty".into()),
        "PATH" => Some("/nonexistent-den-kitty-path".into()),
        _ => None,
    });
    assert!(
        no_bin.contains("not on PATH") && !no_bin.contains("KITTY_LISTEN_ON is unset"),
        "{no_bin}"
    );

    // 3. A partial paste error ("delivered but not submitted") from TerminalControl
    // surfaces verbatim as an Event::Notice.
    struct PartialPasteControl;
    impl TerminalControl for PartialPasteControl {
        fn list_windows(&self) -> Result<Vec<KittyWindow>, LaunchError> {
            Ok(vec![KittyWindow {
                id: 42,
                title: "claude".to_owned(),
                is_focused: false,
                cwd: Some(worktree(7).into()),
                foreground_cmdlines: vec![vec![
                    "claude".to_owned(),
                    "-n".to_owned(),
                    SESSION_7.to_owned(),
                ]],
            }])
        }
        fn focus_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
        fn get_window_text(&self, _win_id: &str) -> Result<String, LaunchError> {
            Ok(String::new())
        }
        fn send_text(
            &self,
            win_id: &str,
            _expected_session: &str,
            _text: &str,
        ) -> Result<(), LaunchError> {
            Err(LaunchError {
                operation: format!("send text to kitty window {win_id}"),
                detail: "text was delivered but not submitted (kitty window 42 is no longer open)"
                    .to_owned(),
            })
        }
        fn close_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
    }
    let ports_partial = Ports {
        terminal_control: Some(Arc::new(PartialPasteControl)),
        ..ports(Arc::new(FakeGitHub::default()), now())
    };
    let partial_events = perform(
        &Effect::SendJobText {
            id: SteeringId(11),
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "check ci".to_owned(),
        },
        &ports_partial,
    );
    assert!(
        matches!(
            partial_events.as_slice(),
            [Event::SteeringFinished {
                id: SteeringId(11),
                error: Some(message),
                pre_delivery: false,
            }] if message.contains("delivered but not submitted")
                && message.contains("Steering incomplete")
        ),
        "{partial_events:?}"
    );
}

#[test]
fn steering_draft_recovers_on_pre_delivery_failure_but_not_after_paste() {
    // 1. Pre-delivery failure (no matching Kitty window) restores the steering
    // draft so pressing `s` reopens it for retry once the window is available.
    let control = Arc::new(FakeTerminalControl::with_windows(Vec::new()));
    let mut harness = harness_with(|h| live_job(h, 7)).with_terminal_control(control.clone());
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);

    press(&mut harness, Key::Char('s'));
    for ch in "rerun failing check".chars() {
        press(&mut harness, Key::Char(ch));
    }
    press(&mut harness, Key::Enter);
    assert!(control.sent_text().is_empty());
    assert!(
        messages(sheet(&harness)).contains("No open Kitty window"),
        "{}",
        messages(sheet(&harness))
    );
    // Draft was restored onto the sheet (non-editing until `s` is pressed).
    let retained = sheet(&harness)
        .prompt
        .as_ref()
        .expect("unsent draft should be retained on pre-delivery failure");
    assert_eq!(retained.text, "rerun failing check");
    assert!(!retained.editing);

    // Once the Job's Kitty window exists, pressing `s` then `Enter` sends the
    // recovered draft without retyping, and clears it on success.
    control.set_windows(vec![KittyWindow {
        id: 42,
        title: "claude".to_owned(),
        is_focused: false,
        cwd: Some(worktree(7).into()),
        foreground_cmdlines: vec![vec![
            "claude".to_owned(),
            "-n".to_owned(),
            SESSION_7.to_owned(),
        ]],
    }]);
    press(&mut harness, Key::Char('s'));
    assert_eq!(
        sheet(&harness)
            .prompt
            .as_ref()
            .map(|p| (p.text.as_str(), p.editing)),
        Some(("rerun failing check", true))
    );
    press(&mut harness, Key::Enter);
    assert_eq!(
        control.sent_text(),
        vec![("42".to_owned(), "rerun failing check".to_owned())]
    );
    assert!(sheet(&harness).prompt.is_none());

    // 2. Post-paste partial failure MUST NOT restore the draft (never encourage
    // blindly double-pasting after text was already delivered).
    struct UnknownSubmitControl;
    impl TerminalControl for UnknownSubmitControl {
        fn list_windows(&self) -> Result<Vec<KittyWindow>, LaunchError> {
            Ok(vec![KittyWindow {
                id: 42,
                title: "claude".to_owned(),
                is_focused: false,
                cwd: Some(worktree(7).into()),
                foreground_cmdlines: vec![vec![
                    "claude".to_owned(),
                    "-n".to_owned(),
                    SESSION_7.to_owned(),
                ]],
            }])
        }
        fn focus_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
        fn get_window_text(&self, _win_id: &str) -> Result<String, LaunchError> {
            Ok(String::new())
        }
        fn send_text(
            &self,
            win_id: &str,
            _expected_session: &str,
            _text: &str,
        ) -> Result<(), LaunchError> {
            Err(LaunchError {
                operation: format!("send text to kitty window {win_id}"),
                detail: "text was delivered; submit result is unknown (timeout): inspect window 42 before pressing Enter".to_owned(),
            })
        }
        fn close_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
    }
    let mut post_paste =
        harness_with(|h| live_job(h, 7)).with_terminal_control(Arc::new(UnknownSubmitControl));
    select(&mut post_paste, 7);
    press(&mut post_paste, Key::Char('c'));
    press(&mut post_paste, Key::Char('s'));
    for ch in "do not double paste".chars() {
        press(&mut post_paste, Key::Char(ch));
    }
    press(&mut post_paste, Key::Enter);
    assert!(
        messages(sheet(&post_paste)).contains("Steering incomplete"),
        "{}",
        messages(sheet(&post_paste))
    );
    assert!(
        sheet(&post_paste).prompt.is_none(),
        "post-paste failure must not restore draft for blind resend"
    );
}

#[test]
fn switching_fork_target_back_to_live_job_clears_launch_prompt_before_steer() {
    const FORK_CLONE: &str = "/home/me/dev/fork";
    const FORK_WT: &str = "/home/me/dev/fork/.claude/worktrees/feat_issue-9";
    let fork_repo = RepoId::new("octo", "fork");
    let issue_item = WorkItemId::Issue {
        repo: fork_repo.clone(),
        number: 9,
    };
    let existing_job = JobRecord {
        subject: JobSubject::GitHub(issue_item.clone()),
        next_step: NextStep::Implement,
        target: fork_repo,
        main_clone: FORK_CLONE.into(),
        worktree: FORK_WT.into(),
        branch: "feat_issue-9".to_owned(),
        session: "fork-issue9-implement".to_owned(),
        launched_at: now(),
        permission_mode: None,
        outcome: None,
    };
    let obs = ObservationBuilder::new()
        .owner("octo")
        .fork("octo/fork", Some("upstream/fork"))
        .issue(issue("octo/fork", 9).assignee(ME))
        .build();
    let fork_config = Config {
        owners: vec!["octo".to_owned()],
        main_clone_root: Some(PathBuf::from(ROOT)),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: Vec::new(),
    };
    let mut harness = Harness::new(Ok(fork_config));
    harness.workspace.add_clone(
        FORK_CLONE,
        &[
            ("origin", "git@github.com:octo/fork.git"),
            ("upstream", "git@github.com:upstream/fork.git"),
        ],
    );
    harness
        .workspace
        .set_remote_head(FORK_CLONE, "origin", "main", HEAD_7);
    harness
        .workspace
        .set_remote_head(FORK_CLONE, "upstream", "main", HEAD_7);
    harness.workspace.add_existing(FORK_WT);
    harness
        .workspace
        .register_worktree(FORK_CLONE, FORK_WT, Some("feat_issue-9"));
    harness.jobs.holding(existing_job);
    harness.answer(Ok(obs));
    harness.start();

    // 1. Open launch sheet -> finds LiveJob.
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);

    // 2. Press `f` to start fresh -> Ready with launch prompt; edit the launch prompt.
    press(&mut harness, Key::Char('f'));
    assert_eq!(sheet(&harness).status, LaunchStatus::Ready);
    press(&mut harness, Key::Char('e'));
    for ch in " FRESH_EDIT".chars() {
        press(&mut harness, Key::Char(ch));
    }
    press(&mut harness, Key::Esc);
    let edited_launch_prompt = sheet(&harness)
        .prompt
        .as_ref()
        .expect("fresh launch prompt")
        .text
        .clone();
    assert!(edited_launch_prompt.ends_with(" FRESH_EDIT"));

    // 3. Press `u` to switch target -> re-inspection finds the existing LiveJob again.
    press(&mut harness, Key::Char('u'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);
    assert!(
        sheet(&harness).prompt.is_none(),
        "entering LiveJob must clear any launch prompt: {:?}",
        sheet(&harness).prompt
    );

    // 4. Press `s` to steer -> editor starts empty (never pre-filled with the launch prompt).
    press(&mut harness, Key::Char('s'));
    let steer_prompt = sheet(&harness)
        .prompt
        .as_ref()
        .expect("steering editor active");
    assert!(steer_prompt.editing);
    assert_eq!(
        steer_prompt.text, "",
        "steering editor must start empty, not carry launch instructions"
    );
    press(&mut harness, Key::Esc);

    // 5. Saved fresh-launch edits remain intact if the user chooses `f` again.
    press(&mut harness, Key::Char('f'));
    assert_eq!(sheet(&harness).status, LaunchStatus::Ready);
    assert_eq!(
        sheet(&harness).prompt.as_ref().map(|p| p.text.as_str()),
        Some(edited_launch_prompt.as_str())
    );
}

#[test]
fn steering_draft_ignores_unrelated_notices_and_correlates_by_submission_id() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);

    // (a) Submit steering A without settling its SendJobText yet.
    press(&mut harness, Key::Char('s'));
    for ch in "draft A".chars() {
        press(&mut harness, Key::Char(ch));
    }
    let effects_a = harness.key(Key::Enter);
    let id_a = effects_a
        .iter()
        .find_map(|e| match e {
            Effect::SendJobText { id, text, .. } if text == "draft A" => Some(*id),
            _ => None,
        })
        .expect("expected SendJobText for draft A");

    // An unrelated focus-failure Notice while steering A is in flight must NOT
    // touch pending_steering or restore anything early.
    harness.send(Event::Notice {
        message: "No open Kitty window found for Job focus-other".to_owned(),
    });
    assert!(sheet(&harness).prompt.is_none());

    // When steering A's own pre-delivery failure arrives, draft A IS still restored.
    harness.send(Event::SteeringFinished {
        id: id_a,
        error: Some("No open Kitty window found for Job".to_owned()),
        pre_delivery: true,
    });
    assert_eq!(
        sheet(&harness).prompt.as_ref().map(|p| p.text.as_str()),
        Some("draft A")
    );

    // (b) Submit steering A2, then before A2 finishes submit steering B.
    // Clear the restored draft by opening `s`, cancelling with Esc, then submitting fresh A2.
    press(&mut harness, Key::Char('s'));
    press(&mut harness, Key::Esc);
    press(&mut harness, Key::Char('s'));
    for ch in "submission A2".chars() {
        press(&mut harness, Key::Char(ch));
    }
    let effects_a2 = harness.key(Key::Enter);
    let id_a2 = effects_a2
        .iter()
        .find_map(|e| match e {
            Effect::SendJobText { id, text, .. } if text == "submission A2" => Some(*id),
            _ => None,
        })
        .expect("expected SendJobText for A2");

    press(&mut harness, Key::Char('s'));
    for ch in "submission B".chars() {
        press(&mut harness, Key::Char(ch));
    }
    let effects_b = harness.key(Key::Enter);
    let id_b = effects_b
        .iter()
        .find_map(|e| match e {
            Effect::SendJobText { id, text, .. } if text == "submission B" => Some(*id),
            _ => None,
        })
        .expect("expected SendJobText for B");
    assert_ne!(id_a2, id_b);

    // Stale pre-delivery failure for A2 must NOT restore A2 over B or clear B's pending draft.
    harness.send(Event::SteeringFinished {
        id: id_a2,
        error: Some("No open Kitty window found for Job".to_owned()),
        pre_delivery: true,
    });
    assert!(
        sheet(&harness).prompt.is_none(),
        "stale A2 failure must not restore A2 while B is pending: {:?}",
        sheet(&harness).prompt
    );

    // Stale EffectRejected for A2 must also NOT clobber B.
    harness.send(Event::EffectRejected {
        effect: Box::new(Effect::SendJobText {
            id: id_a2,
            session: SESSION_7.to_owned(),
            worktree: worktree(7).into(),
            text: "submission A2".to_owned(),
        }),
        reason: "busy".to_owned(),
    });
    assert!(sheet(&harness).prompt.is_none());

    // Now B fails pre-delivery -> restores B (not A2).
    harness.send(Event::SteeringFinished {
        id: id_b,
        error: Some("No open Kitty window found for Job".to_owned()),
        pre_delivery: true,
    });
    assert_eq!(
        sheet(&harness).prompt.as_ref().map(|p| p.text.as_str()),
        Some("submission B")
    );
}

#[test]
fn infer_outcomes_prefers_explicit_merged_state_over_earlier_open_pr_listing() {
    let ts = now();
    // PR 9 appears BOTH in `pull_requests` (fetched earlier in the survey while
    // still open) AND as `Merged` in `member_states` (fetched later).
    // PR 10 appears BOTH in `pull_requests` AND as `LinkedPrState::Merged` on an issue.
    let obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 9).author(ME).changes_requested())
        .member_state(
            "octo/app",
            9,
            PullRequestState::Merged {
                merged_at: Some(ts),
            },
        )
        .pull_request(pr("octo/app", 10).author(ME).changes_requested())
        .issue(issue("octo/app", 1).linked(
            LinkKind::ClosingReference,
            "octo/app",
            10,
            LinkedPrState::Merged,
        ))
        .build();

    let land_job = JobRecord {
        subject: JobSubject::LandingGroup(LandingGroupSubject {
            issue: WorkItemId::Issue {
                repo: RepoId::new("octo", "app"),
                number: 1,
            },
            identifier: "TEAM-1".to_owned(),
            members: vec![LandedMember {
                pr: PullRequestRef::new(RepoId::new("octo", "app"), 9),
                head: HEAD_7.to_owned(),
            }],
        }),
        next_step: NextStep::Land,
        target: RepoId::new("octo", "app"),
        main_clone: CLONE.into(),
        worktree: format!("{WORKTREES}/land-team-1").into(),
        branch: "feature-9".to_owned(),
        session: "team-1-land".to_owned(),
        launched_at: ts,
        permission_mode: None,
        outcome: None,
    };

    let checks = vec![
        JobCheck {
            job: job(9),
            state: WorktreeState::Missing,
            activity: None,
        },
        JobCheck {
            job: job(10),
            state: WorktreeState::Missing,
            activity: None,
        },
        JobCheck {
            job: land_job,
            state: WorktreeState::Missing,
            activity: None,
        },
    ];
    let inferred = infer_outcomes(&checks, &obs, &[], ts);
    let kinds: Vec<(&str, JobOutcomeKind)> = inferred
        .iter()
        .map(|(k, o)| (k.session.as_str(), o.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("app-pr9-address-review", JobOutcomeKind::Merged),
            ("app-pr10-address-review", JobOutcomeKind::Merged),
            ("team-1-land", JobOutcomeKind::Merged),
        ]
    );
}

#[test]
fn failed_worktree_list_on_missing_folder_is_unknown_and_never_persists_abandoned() {
    let harness = harness_with(|h| {
        // PR 8's folder is absent on disk, AND `git worktree list` fails.
        h.jobs.holding(job(8));
        h.workspace.fail("worktree-list", "git timed out after 30s");
    });
    assert_eq!(marker(&harness.view, 8), Some(JobMarker::Unknown));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref()),
        None,
        "failed git worktree list must not persist Abandoned"
    );
}

#[test]
fn timed_out_open_window_does_not_record_terminal_failed_outcome() {
    let mut harness = harness_with(|h| {
        h.launcher
            .fail_window("`kitty` did not finish within 15s and was stopped");
    });
    select(&mut harness, 8);
    press(&mut harness, Key::Char('c'));
    press(&mut harness, Key::Enter);
    assert_eq!(sheet(&harness).status, LaunchStatus::Failed);
    assert!(
        harness.jobs.records().is_empty(),
        "ambiguous OpenWindow timeout must not record a terminal Failed outcome: {:?}",
        harness.jobs.records()
    );
}

#[test]
fn abandoned_job_is_not_live_and_reconciles_to_merged_on_later_survey() {
    let mut harness = harness_with(|h| {
        // PR 8's worktree is gone while PR 8 is still open -> marked Abandoned.
        h.jobs.holding(job(8));
    });
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Abandoned)
    );
    // Even if a worktree were present, an Abandoned Job is NOT treated as Live.
    let abandoned_present = JobCheck {
        job: harness.jobs.records()[0].clone(),
        state: WorktreeState::Present,
        activity: Some(SessionActivity::Idle),
    };
    assert!(!abandoned_present.is_live());
    assert_ne!(marker(&harness.view, 8), Some(JobMarker::Live));

    // On a subsequent survey where PR 8 is observed merged, Abandoned reconciles to Merged.
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).changes_requested())
        .issue(issue("octo/app", 1).linked(
            LinkKind::ClosingReference,
            "octo/app",
            8,
            LinkedPrState::Merged,
        ))
        .build()));
    press(&mut harness, Key::Char('r'));
    assert_eq!(
        harness
            .jobs
            .records()
            .iter()
            .find(|r| r.session == "app-pr8-address-review")
            .and_then(|r| r.outcome.as_ref())
            .map(|o| o.kind),
        Some(JobOutcomeKind::Merged)
    );
}

#[test]
fn check_jobs_prioritizes_unresolved_jobs_ahead_of_ended_history_under_200_cap()
-> Result<(), Box<dyn std::error::Error>> {
    use den::handoff::live::{MAX_JOBS_CHECKED, check_jobs};
    let base: jiff::Timestamp = "2026-11-19T12:00:00Z".parse()?;
    let harness = harness_with(|h| {
        worktree_in_use(h, 7);
        worktree_in_use(h, 8);
    });

    // Two older unresolved Jobs (None and NeedsHuman), plus MAX_JOBS_CHECKED
    // newer ended historical records across distinct worktrees.
    let mut active_open = job(7);
    active_open.launched_at = base;
    let mut active_needs_human = job(8);
    active_needs_human.launched_at = base.checked_add(jiff::SignedDuration::from_secs(1))?;
    active_needs_human.outcome = Some(JobOutcome {
        kind: JobOutcomeKind::NeedsHuman,
        recorded_at: base,
        detail: None,
    });

    let mut records = vec![active_open.clone(), active_needs_human.clone()];
    for i in 0..MAX_JOBS_CHECKED {
        let n = 100 + i as u64;
        let ts = base.checked_add(jiff::SignedDuration::from_secs(10 + i as i64))?;
        let kind = match i % 4 {
            0 => JobOutcomeKind::Merged,
            1 => JobOutcomeKind::Closed,
            2 => JobOutcomeKind::Failed,
            _ => JobOutcomeKind::Abandoned,
        };
        let mut rec = job(n);
        rec.launched_at = ts;
        rec.outcome = Some(JobOutcome {
            kind,
            recorded_at: ts,
            detail: None,
        });
        records.push(rec);
    }

    let checked = check_jobs(
        &records,
        harness.workspace.as_ref(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(checked.checks.len(), MAX_JOBS_CHECKED);
    assert_eq!(checked.not_checked, 2);
    assert!(
        checked
            .checks
            .iter()
            .any(|c| c.job.session == active_open.session && c.is_live()),
        "unresolved open Live Job must not be evicted by ended history"
    );
    assert!(
        checked
            .checks
            .iter()
            .any(|c| c.job.session == active_needs_human.session && c.is_live()),
        "unresolved NeedsHuman Live Job must not be evicted by ended history"
    );
    Ok(())
}

#[test]
fn infer_outcomes_suppresses_needs_human_when_pr_is_observed_merged() {
    let ts = now();
    // PR 7 appears in `pull_requests` with a NeedsDecision point AND later in
    // the same survey is observed Merged in `member_states`.
    let obs = ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(
            pr("octo/app", 7)
                .author(ME)
                .review_body(
                    101,
                    "reviewer",
                    ReviewVerdict::Commented,
                    support::build::NOW,
                    true,
                )
                .comment(
                    201,
                    ME,
                    support::build::NOW,
                    "<!-- den:point 101.1 needs-decision -->\nPick A or B?",
                ),
        )
        .member_state(
            "octo/app",
            7,
            PullRequestState::Merged {
                merged_at: Some(ts),
            },
        )
        .build();
    let checks = vec![JobCheck {
        job: job(7),
        state: WorktreeState::Present,
        activity: Some(SessionActivity::Idle),
    }];
    assert!(
        infer_outcomes(&checks, &obs, &[], ts).is_empty(),
        "NeedsHuman must be suppressed when PR is already observed Merged"
    );
}

#[test]
fn steering_classifies_kitty_spawn_errors_as_pre_delivery_but_keeps_timeout_post_delivery() {
    struct StaticSendErrorControl(&'static str);
    impl TerminalControl for StaticSendErrorControl {
        fn list_windows(&self) -> Result<Vec<KittyWindow>, LaunchError> {
            Ok(vec![KittyWindow {
                id: 42,
                title: "claude".to_owned(),
                is_focused: false,
                cwd: Some(worktree(7).into()),
                foreground_cmdlines: vec![vec![
                    "claude".to_owned(),
                    "-n".to_owned(),
                    SESSION_7.to_owned(),
                ]],
            }])
        }
        fn focus_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
        fn get_window_text(&self, _win_id: &str) -> Result<String, LaunchError> {
            Ok(String::new())
        }
        fn send_text(
            &self,
            win_id: &str,
            _expected_session: &str,
            _text: &str,
        ) -> Result<(), LaunchError> {
            Err(LaunchError {
                operation: format!("send text to kitty window {win_id}"),
                detail: self.0.to_owned(),
            })
        }
        fn close_window(&self, _win_id: &str) -> Result<(), LaunchError> {
            Ok(())
        }
    }

    let run = |detail: &'static str| {
        let test_ports = Ports {
            terminal_control: Some(Arc::new(StaticSendErrorControl(detail))),
            ..ports(Arc::new(FakeGitHub::default()), now())
        };
        perform(
            &Effect::SendJobText {
                id: SteeringId(50),
                session: SESSION_7.to_owned(),
                worktree: worktree(7).into(),
                text: "keep draft".to_owned(),
            },
            &test_ports,
        )
    };

    for spawn_err in [
        "`/usr/bin/kitty` was not found on PATH",
        "`/usr/bin/kitty` could not be started: Permission denied (os error 13)",
    ] {
        let events = run(spawn_err);
        assert!(
            matches!(
                events.as_slice(),
                [Event::SteeringFinished {
                    pre_delivery: true,
                    error: Some(_),
                    ..
                }]
            ),
            "{spawn_err}: {events:?}"
        );
    }

    for ambiguous_or_post in [
        "`/usr/bin/kitty` did not finish within 5s and was stopped",
        "text was delivered; submit result is unknown (`kitty` could not be started: Permission denied)",
    ] {
        let events = run(ambiguous_or_post);
        assert!(
            matches!(
                events.as_slice(),
                [Event::SteeringFinished {
                    pre_delivery: false,
                    error: Some(_),
                    ..
                }]
            ),
            "{ambiguous_or_post}: {events:?}"
        );
    }
}

#[test]
fn pre_delivery_steering_failure_while_editing_restores_into_empty_editor_or_preserves_typing() {
    let mut harness = harness_with(|h| live_job(h, 7));
    select(&mut harness, 7);
    press(&mut harness, Key::Char('c'));
    assert_eq!(sheet(&harness).status, LaunchStatus::LiveJob);

    // 1. Submit steering A, then immediately open an empty editor with `s`.
    press(&mut harness, Key::Char('s'));
    for ch in "first steering".chars() {
        press(&mut harness, Key::Char(ch));
    }
    let effects_a = harness.key(Key::Enter);
    let id_a = effects_a
        .iter()
        .find_map(|e| match e {
            Effect::SendJobText { id, .. } => Some(*id),
            _ => None,
        })
        .expect("SendJobText A");
    press(&mut harness, Key::Char('s'));
    assert_eq!(
        sheet(&harness)
            .prompt
            .as_ref()
            .map(|p| (p.text.as_str(), p.editing)),
        Some(("", true))
    );
    // Pre-delivery failure restores "first steering" directly into the empty editor.
    harness.send(Event::SteeringFinished {
        id: id_a,
        error: Some("No open Kitty window found for Job".to_owned()),
        pre_delivery: true,
    });
    assert_eq!(
        sheet(&harness)
            .prompt
            .as_ref()
            .map(|p| (p.text.as_str(), p.editing)),
        Some(("first steering", true))
    );

    // 2. Submit again, open `s`, and start typing new text before failure returns.
    let effects_b = harness.key(Key::Enter);
    let id_b = effects_b
        .iter()
        .find_map(|e| match e {
            Effect::SendJobText { id, .. } => Some(*id),
            _ => None,
        })
        .expect("SendJobText B");
    press(&mut harness, Key::Char('s'));
    for ch in "new draft".chars() {
        press(&mut harness, Key::Char(ch));
    }
    harness.send(Event::SteeringFinished {
        id: id_b,
        error: Some("No open Kitty window found for Job".to_owned()),
        pre_delivery: true,
    });
    // Active typing is NOT overwritten, and the failed draft is preserved in the notice.
    assert_eq!(
        sheet(&harness)
            .prompt
            .as_ref()
            .map(|p| (p.text.as_str(), p.editing)),
        Some(("new draft", true))
    );
    assert!(
        messages(sheet(&harness)).contains("unsent: first steering"),
        "failed text should be preserved in notice: {}",
        messages(sheet(&harness))
    );
}

#[test]
fn check_jobs_prioritizes_abandoned_ahead_of_final_history_under_200_cap()
-> Result<(), Box<dyn std::error::Error>> {
    use den::handoff::live::{MAX_JOBS_CHECKED, check_jobs};
    let harness = harness_with(|_| {});
    let base_ts = now();
    let mut abandoned = job(1);
    abandoned.launched_at = base_ts;
    abandoned.outcome = Some(JobOutcome {
        kind: JobOutcomeKind::Abandoned,
        recorded_at: base_ts,
        detail: Some("worktree gone while PR looked open".to_owned()),
    });

    let mut all_jobs = vec![abandoned];
    for i in 0..MAX_JOBS_CHECKED {
        let n = 100 + i as u64;
        let ts = base_ts.checked_add(jiff::SignedDuration::from_secs(10 + i as i64))?;
        let mut rec = job(n);
        rec.launched_at = ts;
        rec.outcome = Some(JobOutcome {
            kind: JobOutcomeKind::Merged,
            recorded_at: ts,
            detail: Some("merged".to_owned()),
        });
        all_jobs.push(rec);
    }

    let result = check_jobs(
        &all_jobs,
        harness.workspace.as_ref(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(result.checks.len(), MAX_JOBS_CHECKED);
    assert_eq!(result.not_checked, 1);
    assert!(
        result
            .checks
            .iter()
            .any(|c| c.job.session == "app-pr1-address-review"),
        "older Abandoned Job must be checked ahead of 200 newer Merged records so it can reconcile"
    );
    Ok(())
}

#[test]
fn competing_failed_launch_does_not_hide_running_job_for_same_worktree()
-> Result<(), Box<dyn std::error::Error>> {
    use den::handoff::live::check_jobs;
    let t_live = now();
    let t_failed = t_live.checked_add(jiff::SignedDuration::from_secs(1))?;

    let mut running = job(7);
    running.launched_at = t_live;
    running.outcome = None;

    let mut competing_fail = job(7);
    competing_fail.launched_at = t_failed;
    competing_fail.outcome = Some(JobOutcome {
        kind: JobOutcomeKind::Failed,
        recorded_at: t_failed,
        detail: Some("could not add worktree: already exists".to_owned()),
    });

    let harness = harness_with(|h| {
        worktree_in_use(h, 7);
    });
    let result = check_jobs(
        &[running, competing_fail],
        harness.workspace.as_ref(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(result.checks.len(), 1);
    assert!(
        result.checks[0].is_live(),
        "running Job must stay live despite newer competing Failed attempt"
    );
    assert_eq!(result.checks[0].job.launched_at, t_live);
    assert_eq!(result.checks[0].job.outcome, None);
    Ok(())
}
