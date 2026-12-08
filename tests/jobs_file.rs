//! The Job records file across formats (thin adapter checks in a temp
//! directory): a file milestone 1 wrote (format 1, a GitHub Work Item per
//! record) still loads, each record's subject a GitHub Work Item, and the next
//! append keeps every earlier record and writes the current format. A
//! coordination Job's permission mode (#39) reads back; a coding Job's record
//! has no such key. Format 3 adds that key, so a den reading only format 2
//! refuses the file instead of dropping the mode when it rewrites it; a
//! format-2 file still loads. Format 4 (#40) adds the Landing Group subject
//! of a Land Job, stored under a pinned name; a format-3 file still loads.
//! Format 5 adds Linear Issue subjects and retains format-4 records from
//! either the Land or the pre-integration Linear writes branch.

// Test code: helpers outside #[test] fns may fail loudly too (clippy.toml covers only #[test]).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use den::{
    domain::{LinearIssueId, NextStep, RepoId, WorkItemId, facts::PullRequestRef},
    handoff::PermissionMode,
    jobs::{
        FileJobStore, JOBS_FILE, JOBS_FORMAT, JobKey, JobOutcome, JobOutcomeKind, JobRecord,
        JobStoreError, JobSubject, LandedMember, LandingGroupSubject, MAX_JOBS_BYTES,
    },
    ports::JobStore,
};
use std::{fs, path::PathBuf};

/// A temp state directory holding the Job records milestone 1 wrote.
fn milestone_1_store() -> (tempfile::TempDir, FileJobStore) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(JOBS_FILE);
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/milestone-1/jobs.json"),
        &path,
    )
    .unwrap();
    (temp, FileJobStore::new(path))
}

fn format_of(store: &FileJobStore) -> u64 {
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    body["format"].as_u64().unwrap()
}

fn octo_app() -> RepoId {
    RepoId::new("octo", "app")
}

#[test]
fn a_milestone_1_file_loads_with_github_work_items_as_subjects() {
    let (_temp, store) = milestone_1_store();
    let records = store.load().unwrap();
    let subjects: Vec<&JobSubject> = records.iter().map(|r| &r.subject).collect();
    assert_eq!(
        subjects,
        [
            &JobSubject::GitHub(WorkItemId::PullRequest {
                repo: octo_app(),
                number: 7
            }),
            &JobSubject::GitHub(WorkItemId::Issue {
                repo: octo_app(),
                number: 12
            }),
        ]
    );
    let pr_job = &records[0];
    assert_eq!(pr_job.next_step, NextStep::AddressReview);
    assert_eq!(pr_job.target, octo_app());
    assert_eq!(pr_job.main_clone, PathBuf::from("/home/me/dev/app"));
    assert_eq!(
        pr_job.worktree,
        PathBuf::from("/home/me/dev/app/.claude/worktrees/feature-7")
    );
    assert_eq!(pr_job.branch, "feature-7");
    assert_eq!(pr_job.session, "app-pr7-address-review");
    assert_eq!(pr_job.launched_at.to_string(), "2026-11-19T12:00:00Z");
}

#[test]
fn appending_to_a_milestone_1_file_keeps_its_records_and_writes_the_current_format() {
    let (_temp, store) = milestone_1_store();
    let earlier = store.load().unwrap();
    assert_eq!(format_of(&store), 1);
    let new = JobRecord {
        subject: JobSubject::GitHub(WorkItemId::PullRequest {
            repo: octo_app(),
            number: 8,
        }),
        ..earlier[0].clone()
    };
    store.record(&new).unwrap();

    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    let mut expected = earlier;
    expected.push(new);
    assert_eq!(store.load().unwrap(), expected);
}

#[test]
fn a_subject_reads_back_as_written() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let (_m1, milestone_1) = milestone_1_store();
    let mut records = milestone_1.load().unwrap();
    records[1].subject = JobSubject::GitHub(WorkItemId::Run {
        repo: octo_app(),
        workflow: den::domain::WorkflowId(".github/workflows/ci.yml".to_owned()),
    });
    for record in &records {
        store.record(record).unwrap();
    }
    assert_eq!(store.load().unwrap(), records);
}

#[test]
fn a_coordination_jobs_permission_mode_reads_back_and_a_coding_jobs_record_has_none() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let coding = store_record();
    let coordination = JobRecord {
        next_step: NextStep::RequestReview,
        permission_mode: Some(PermissionMode::ApprovalRequired),
        ..store_record()
    };
    store.record(&coding).unwrap();
    store.record(&coordination).unwrap();
    assert_eq!(store.load().unwrap(), [coding, coordination]);
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    assert!(body["jobs"][0].get("permission_mode").is_none(), "{body}");
    // Review on #50: the stored name is pinned (`approval_required`), no
    // longer the Rust variant's name, so a rename can't change the file.
    assert_eq!(body["jobs"][1]["permission_mode"], "approval_required");
}

/// A format-3 file written before the mode's name was pinned stored the Rust
/// variant's name, `"ApprovalRequired"`. It still loads, and the next append
/// rewrites it under the pinned name.
#[test]
fn a_permission_mode_from_before_the_pinned_name_still_loads() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let written_before_the_pin = r#"{
  "format": 3,
  "jobs": [
    {
      "subject": {
        "github": {
          "PullRequest": {
            "repo": { "owner": "octo", "name": "app" },
            "number": 7
          }
        }
      },
      "next_step": "RequestReview",
      "target": { "owner": "octo", "name": "app" },
      "main_clone": "/home/me/dev/app",
      "worktree": "/home/me/dev/app/.claude/worktrees/feature-7",
      "branch": "feature-7",
      "session": "app-pr7-request-review",
      "launched_at": "2026-11-19T12:00:00Z",
      "permission_mode": "ApprovalRequired"
    }
  ]
}"#;
    fs::write(store.path(), written_before_the_pin).unwrap();

    let records = store.load().unwrap();
    assert_eq!(
        records
            .iter()
            .map(|r| r.permission_mode)
            .collect::<Vec<_>>(),
        [Some(PermissionMode::ApprovalRequired)]
    );

    store.record(&store_record()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(
        body["jobs"][0]["permission_mode"], "approval_required",
        "{body}"
    );
}

/// Format 2 is the format before `permission_mode`: the format an older den
/// writes and reads. A file carrying a mode must be above it, or that den
/// would read it, ignore the mode and drop it on its next append.
const FORMAT_WITHOUT_PERMISSION_MODE: u64 = 2;

#[test]
fn a_file_with_a_permission_mode_is_a_format_an_older_den_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    store
        .record(&JobRecord {
            next_step: NextStep::RequestReview,
            permission_mode: Some(PermissionMode::ApprovalRequired),
            ..store_record()
        })
        .unwrap();
    assert!(
        format_of(&store) > FORMAT_WITHOUT_PERMISSION_MODE,
        "format {}",
        format_of(&store)
    );
}

/// Acceptance (#72): a Merge Job recorded before Merge became a Coordination
/// Job has no stored mode; reopening it runs in Merge's mode now, ask-first.
#[test]
fn a_merge_record_from_before_its_mode_reopens_ask_first() {
    let earlier = JobRecord {
        next_step: NextStep::Merge,
        permission_mode: None,
        ..store_record()
    };
    assert_eq!(
        earlier.reopen_mode(&den::domain::LinearWorkflowPolicy::default()),
        Some(PermissionMode::ApprovalRequired)
    );
}

#[test]
fn a_format_2_file_loads_and_the_next_append_writes_the_current_format() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    // A file as a den before #39 wrote it: format 2, no `permission_mode`.
    let earlier = JobRecord {
        next_step: NextStep::RequestReview,
        ..store_record()
    };
    let body = serde_json::json!({
        "format": FORMAT_WITHOUT_PERMISSION_MODE,
        "jobs": [serde_json::to_value(&earlier).unwrap()],
    });
    assert!(body["jobs"][0].get("permission_mode").is_none(), "{body}");
    fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
    assert_eq!(store.load().unwrap(), std::slice::from_ref(&earlier));
    assert_eq!(
        // #41 widened `reopen_mode` with the Owner's policy. A Request
        // review's mode doesn't depend on it, so the empty policy keeps this
        // assertion what it was.
        earlier.reopen_mode(&den::domain::LinearWorkflowPolicy::default()),
        Some(PermissionMode::ApprovalRequired),
        "a record from before the field reopens in its Next Step's mode"
    );

    let new = JobRecord {
        permission_mode: Some(PermissionMode::ApprovalRequired),
        ..store_record()
    };
    store.record(&new).unwrap();
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    assert_eq!(store.load().unwrap(), [earlier, new]);
}

/// A file from a newer den is refused as one, naming every format this den
/// reads, and is never overwritten.
#[test]
fn a_newer_format_is_refused_as_a_newer_dens_and_kept() {
    let (_temp, store) = milestone_1_store();
    let mut body: serde_json::Value =
        serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    body["format"] = serde_json::json!(JOBS_FORMAT + 1);
    fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
    let error = store.load().unwrap_err();
    assert!(
        matches!(error, JobStoreError::Newer { found, .. } if found == JOBS_FORMAT + 1),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("written by a newer den")
            && message.contains(&format!("reads formats 1 to {JOBS_FORMAT}")),
        "{message}"
    );
    let before = fs::read(store.path()).unwrap();
    assert!(
        store.record(&store_record()).is_err(),
        "an unreadable file is never overwritten"
    );
    assert_eq!(fs::read(store.path()).unwrap(), before);
}

/// A format no den writes (below the oldest) names what this den reads.
#[test]
fn a_format_below_the_oldest_names_the_formats_read() {
    let (_temp, store) = milestone_1_store();
    let mut body: serde_json::Value =
        serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    body["format"] = serde_json::json!(0);
    fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
    let error = store.load().unwrap_err();
    assert!(
        matches!(error, JobStoreError::Format { found: 0, .. }),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .contains(&format!("reads formats 1 to {JOBS_FORMAT}")),
        "{error}"
    );
}

/// The stored name of a subject is pinned, not the Rust variant's: renaming
/// the variant can't change format 2.
#[test]
fn a_github_subject_is_stored_under_its_pinned_name() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    store.record(&store_record()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(
        body["jobs"][0]["subject"]["github"]["Branch"]["name"], "feature-x",
        "{body}"
    );
}

/// A format-2 file written before the subject name was pinned stored the
/// Rust variant's name, `"GitHub"`. It still loads as a GitHub Work Item, and
/// the next append rewrites it under the pinned name.
#[test]
fn a_format_2_file_from_before_the_pinned_name_still_loads() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let written_before_the_pin = r#"{
  "format": 2,
  "jobs": [
    {
      "subject": {
        "GitHub": {
          "PullRequest": {
            "repo": { "owner": "octo", "name": "app" },
            "number": 7
          }
        }
      },
      "next_step": "AddressReview",
      "target": { "owner": "octo", "name": "app" },
      "main_clone": "/home/me/dev/app",
      "worktree": "/home/me/dev/app/.claude/worktrees/feature-7",
      "branch": "feature-7",
      "session": "app-pr7-address-review",
      "launched_at": "2026-11-19T12:00:00Z"
    }
  ]
}"#;
    fs::write(store.path(), written_before_the_pin).unwrap();

    let records = store.load().unwrap();
    assert_eq!(
        records.iter().map(|r| &r.subject).collect::<Vec<_>>(),
        [&JobSubject::GitHub(WorkItemId::PullRequest {
            repo: octo_app(),
            number: 7
        })]
    );

    store.record(&store_record()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(
        body["jobs"][0]["subject"]["github"]["PullRequest"]["number"], 7,
        "{body}"
    );
    assert_eq!(store.load().unwrap().len(), 2);
}

/// Published format 4 (#40) has Landing Groups but cannot decode Linear Issue
/// subjects; combined files use format 5 so that reader refuses them safely.
const FORMAT_WITHOUT_LINEAR_ISSUES: u64 = 4;

fn linear_record() -> JobRecord {
    JobRecord {
        subject: JobSubject::LinearIssue {
            owner: "acme".to_owned(),
            issue: LinearIssueId::new("acme", "id-8"),
        },
        next_step: NextStep::Start,
        target: RepoId::new("acme", "api"),
        main_clone: "/home/me/dev/api".into(),
        worktree: "/home/me/dev/api/.claude/worktrees/me-team-8-pick-me".into(),
        branch: "me/team-8-pick-me".to_owned(),
        session: "api-team-8-start".to_owned(),
        launched_at: jiff::Timestamp::UNIX_EPOCH,
        permission_mode: None,
        outcome: None,
    }
}

#[test]
fn format_4_subjects_survive_appending_the_other_linear_job_kind() {
    for (earlier, added) in [
        (land_record(), linear_record()),
        (linear_record(), land_record()),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let store = FileJobStore::in_state_dir(temp.path());
        let body = serde_json::json!({ "format": 4, "jobs": [&earlier] });
        fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
        assert_eq!(store.load().unwrap(), std::slice::from_ref(&earlier));

        store.record(&added).unwrap();
        assert_eq!(store.load().unwrap(), [earlier, added]);
        // Both branches wrote format 4; the combined schema needs its own version.
        assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    }
}

/// A Linear Issue's Job (#38) reads back as written, its subject stored under
/// the pinned name `"linear_issue"` (workspace and Linear's permanent ID,
/// under its Owner), in a format an older den refuses.
#[test]
fn a_linear_issue_subject_reads_back_under_its_pinned_name() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    store.record(&linear_record()).unwrap();
    assert_eq!(store.load().unwrap(), [linear_record()]);
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    assert_eq!(
        body["jobs"][0]["subject"]["linear_issue"],
        serde_json::json!({
            "owner": "acme",
            "issue": { "workspace": "acme", "id": "id-8" }
        }),
        "{body}"
    );
    assert!(
        format_of(&store) > FORMAT_WITHOUT_LINEAR_ISSUES,
        "format {}",
        format_of(&store)
    );
    // It is the Linear Issue's Job, and no other Work Item's.
    let subject = &linear_record().subject;
    assert!(subject.covers(&WorkItemId::LinearIssue {
        owner: "ACME".to_owned(),
        issue: LinearIssueId::new("acme", "id-8"),
    }));
    assert!(!subject.covers(&WorkItemId::LinearIssue {
        owner: "acme".to_owned(),
        issue: LinearIssueId::new("acme", "id-9"),
    }));
}

#[test]
fn a_format_4_file_loads_and_the_next_append_writes_the_current_format() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let earlier = JobRecord {
        next_step: NextStep::RequestReview,
        permission_mode: Some(PermissionMode::ApprovalRequired),
        ..store_record()
    };
    let body = serde_json::json!({
        "format": FORMAT_WITHOUT_LINEAR_ISSUES,
        "jobs": [serde_json::to_value(&earlier).unwrap()],
    });
    fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
    assert_eq!(store.load().unwrap(), std::slice::from_ref(&earlier));
    store.record(&linear_record()).unwrap();
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    assert_eq!(store.load().unwrap(), [earlier, linear_record()]);
}

/// A format-1 file milestone 1 wrote right up to the bound: converting it to
/// format 2 (records nested one level deeper) must not lock every later
/// append out, so the next append still succeeds and keeps every record.
#[test]
fn a_milestone_1_file_near_the_bound_still_takes_an_append() {
    let (_temp, store) = milestone_1_store();
    let mut body: serde_json::Value =
        serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    // Every record the same size: five-digit PR numbers.
    let mut template = body["jobs"][0].clone();
    template["work_item"]["PullRequest"]["number"] = serde_json::json!(10_000);
    let indented_len = |jobs: Vec<serde_json::Value>| {
        let mut b = body.clone();
        b["jobs"] = serde_json::Value::Array(jobs);
        serde_json::to_vec_pretty(&b).unwrap().len() as u64
    };
    let one = indented_len(vec![template.clone()]);
    let per_record = indented_len(vec![template.clone(), template.clone()]) - one;
    // Indented as milestone 1 wrote it, within two records of the bound.
    let n = (MAX_JOBS_BYTES - one) / per_record - 1;
    let jobs: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            let mut record = template.clone();
            record["work_item"]["PullRequest"]["number"] = serde_json::json!(10_000 + i);
            record
        })
        .collect();
    body["jobs"] = serde_json::Value::Array(jobs);
    let written = serde_json::to_vec_pretty(&body).unwrap();
    assert!(written.len() as u64 <= MAX_JOBS_BYTES);
    fs::write(store.path(), &written).unwrap();
    let earlier = store.load().unwrap();
    assert_eq!(earlier.len() as u64, n);
    assert!(n < 90_000, "five-digit numbers");
    let indented_as_format_2 = serde_json::to_vec_pretty(&serde_json::json!({
        "format": JOBS_FORMAT,
        "jobs": earlier,
    }))
    .unwrap();
    assert!(
        indented_as_format_2.len() as u64 > MAX_JOBS_BYTES,
        "the fixture must be one that indented format 2 would not fit"
    );

    store.record(&store_record()).unwrap();
    let mut expected = earlier;
    expected.push(store_record());
    assert_eq!(store.load().unwrap(), expected);
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
}

/// Format 3 is the format before the Landing Group subject (#40).
const FORMAT_WITHOUT_LANDING_GROUP: u64 = 3;

fn team_1() -> WorkItemId {
    WorkItemId::LinearIssue {
        owner: "acme".to_owned(),
        issue: LinearIssueId::new("acme", "id-1"),
    }
}

/// A Land Job's record: TEAM-1, landing acme/app#2 then acme/api#1.
fn land_record() -> JobRecord {
    JobRecord {
        subject: JobSubject::LandingGroup(LandingGroupSubject {
            issue: team_1(),
            identifier: "TEAM-1".to_owned(),
            members: vec![
                LandedMember {
                    pr: PullRequestRef::new(RepoId::new("acme", "app"), 2),
                    head: "2".repeat(40),
                },
                LandedMember {
                    pr: PullRequestRef::new(RepoId::new("acme", "api"), 1),
                    head: "1".repeat(40),
                },
            ],
        }),
        next_step: NextStep::Land,
        target: RepoId::new("acme", "app"),
        main_clone: "/home/me/dev/app".into(),
        worktree: "/home/me/dev/app/.claude/worktrees/land_team-1".into(),
        branch: "land_team-1".to_owned(),
        session: "acme-team-1-land".to_owned(),
        launched_at: jiff::Timestamp::UNIX_EPOCH,
        permission_mode: Some(PermissionMode::ApprovalRequired),
        outcome: None,
    }
}

/// A Land Job's Landing Group reads back whole, stored under its pinned
/// name with each member's approved head, in a format a den of format 3
/// refuses (it couldn't decode the subject).
#[test]
fn a_landing_group_subject_is_stored_under_its_pinned_name_and_reads_back() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    store.record(&land_record()).unwrap();
    assert_eq!(store.load().unwrap(), [land_record()]);
    let body: serde_json::Value = serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
    let group = &body["jobs"][0]["subject"]["landing_group"];
    assert_eq!(group["identifier"], "TEAM-1", "{body}");
    assert_eq!(group["members"][0]["pr"]["number"], 2, "{body}");
    assert_eq!(group["members"][0]["head"], "2".repeat(40), "{body}");
    assert_eq!(group["members"][1]["pr"]["repo"]["name"], "api", "{body}");
    assert!(
        format_of(&store) > FORMAT_WITHOUT_LANDING_GROUP,
        "format {}",
        format_of(&store)
    );
}

/// A file as #39's den wrote it (format 3) loads, and the next append keeps
/// its records and writes the current format.
#[test]
fn a_format_3_file_loads_and_the_next_append_writes_the_current_format() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileJobStore::in_state_dir(temp.path());
    let earlier = JobRecord {
        next_step: NextStep::RequestReview,
        permission_mode: Some(PermissionMode::ApprovalRequired),
        ..store_record()
    };
    let body = serde_json::json!({
        "format": FORMAT_WITHOUT_LANDING_GROUP,
        "jobs": [serde_json::to_value(&earlier).unwrap()],
    });
    fs::write(store.path(), serde_json::to_vec(&body).unwrap()).unwrap();
    assert_eq!(store.load().unwrap(), std::slice::from_ref(&earlier));
    store.record(&land_record()).unwrap();
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    assert_eq!(store.load().unwrap(), [earlier, land_record()]);
}

/// A Landing Group covers its Linear Issue and every member it lands, Repos
/// in any casing; never another Pull Request or a same-numbered one elsewhere.
#[test]
fn a_landing_group_covers_its_linear_issue_and_every_landed_member() {
    let subject = land_record().subject;
    let pr = |owner: &str, name: &str, number| WorkItemId::PullRequest {
        repo: RepoId::new(owner, name),
        number,
    };
    assert!(subject.covers(&team_1()));
    assert!(subject.covers(&pr("acme", "app", 2)));
    assert!(subject.covers(&pr("ACME", "Api", 1)));
    assert!(!subject.covers(&pr("acme", "web", 3)));
    assert!(!subject.covers(&pr("octo", "api", 1)));
    assert!(!subject.covers(&pr("acme", "api", 2)));
    assert!(!subject.covers(&WorkItemId::LinearIssue {
        owner: "acme".to_owned(),
        issue: LinearIssueId::new("acme", "id-2"),
    }));
}

fn store_record() -> JobRecord {
    JobRecord {
        subject: JobSubject::GitHub(WorkItemId::Branch {
            repo: octo_app(),
            name: "feature-x".to_owned(),
        }),
        next_step: NextStep::OpenPr,
        target: octo_app(),
        main_clone: "/home/me/dev/app".into(),
        worktree: "/home/me/dev/app/.claude/worktrees/feature-x".into(),
        branch: "feature-x".to_owned(),
        session: "app-feature-x-open-pr".to_owned(),
        launched_at: jiff::Timestamp::UNIX_EPOCH,
        permission_mode: None,
        outcome: None,
    }
}

/// Format 5 is the format before `outcome` (format 6).
const FORMAT_WITHOUT_OUTCOME: u64 = 5;

#[test]
fn a_format_5_file_loads_with_no_outcome_and_appending_writes_format_6()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let earlier = store_record();
    let earlier_json = serde_json::to_value(&earlier)?;
    assert!(earlier_json.get("outcome").is_none(), "{earlier_json}");
    let body = serde_json::json!({
        "format": FORMAT_WITHOUT_OUTCOME,
        "jobs": [earlier_json],
    });
    fs::write(store.path(), serde_json::to_vec(&body)?)?;

    let loaded = store.load()?;
    assert_eq!(loaded, std::slice::from_ref(&earlier));
    assert_eq!(loaded[0].outcome, None);

    let added = linear_record();
    store.record(&added)?;
    assert_eq!(format_of(&store), 6);
    assert_eq!(format_of(&store), u64::from(JOBS_FORMAT));
    assert_eq!(store.load()?, vec![earlier, added]);
    Ok(())
}

#[test]
fn update_outcome_records_once_on_the_newest_open_record_and_upgrades_format_5_to_6()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let earlier_time: jiff::Timestamp = "2026-11-19T12:00:00Z".parse()?;
    let newer_time: jiff::Timestamp = "2026-11-19T13:00:00Z".parse()?;
    let older = JobRecord {
        launched_at: earlier_time,
        ..store_record()
    };
    let newer = JobRecord {
        launched_at: newer_time,
        ..store_record()
    };
    let other = linear_record();
    let body = serde_json::json!({
        "format": FORMAT_WITHOUT_OUTCOME,
        "jobs": [&older, &newer, &other],
    });
    fs::write(store.path(), serde_json::to_vec(&body)?)?;

    let outcome = JobOutcome {
        kind: JobOutcomeKind::NeedsHuman,
        recorded_at: newer_time,
        detail: Some("idle with review points needing a decision".to_owned()),
    };
    assert!(store.update_outcome(&newer.session, &outcome)?);
    assert_eq!(format_of(&store), 6);

    let parsed: serde_json::Value = serde_json::from_slice(&fs::read(store.path())?)?;
    assert_eq!(parsed["jobs"][1]["outcome"]["kind"], "needs_human");
    assert!(parsed["jobs"][0].get("outcome").is_none());

    let records = store.load()?;
    assert_eq!(records.len(), 3);
    assert_eq!(records[0], older);
    assert_eq!(records[1].outcome, Some(outcome.clone()));
    assert_eq!(records[2], other);

    // Updating a missing session returns Ok(false).
    assert!(!store.update_outcome("no-such-session", &outcome)?);

    // Updating an already-terminal single-record session returns Ok(false).
    let single_dir = tempfile::tempdir()?;
    let single = FileJobStore::in_state_dir(single_dir.path());
    single.record(&other)?;
    assert!(single.update_outcome(&other.session, &outcome)?);
    assert!(!single.update_outcome(&other.session, &outcome)?);
    Ok(())
}

#[test]
fn a_format_7_file_is_refused_as_newer_and_kept_by_load_and_update_outcome()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let rec = store_record();
    let body = serde_json::json!({
        "format": 7,
        "jobs": [&rec],
    });
    let before = serde_json::to_vec(&body)?;
    fs::write(store.path(), &before)?;

    let load_err = store.load();
    assert!(
        matches!(load_err, Err(JobStoreError::Newer { found: 7, .. })),
        "{load_err:?}"
    );
    let outcome = JobOutcome {
        kind: JobOutcomeKind::Abandoned,
        recorded_at: jiff::Timestamp::UNIX_EPOCH,
        detail: None,
    };
    let update_err = store.update_outcome(&rec.session, &outcome);
    assert!(
        matches!(update_err, Err(JobStoreError::Newer { found: 7, .. })),
        "{update_err:?}"
    );
    assert_eq!(fs::read(store.path())?, before);
    Ok(())
}

#[test]
fn needs_human_outcome_can_update_to_a_terminal_outcome_which_then_stays_immutable()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let rec = store_record();
    store.record(&rec)?;
    let key = JobKey::of(&rec);
    let t1: jiff::Timestamp = "2026-11-19T12:30:00Z".parse()?;
    let t2: jiff::Timestamp = "2026-11-19T13:00:00Z".parse()?;
    let t3: jiff::Timestamp = "2026-11-19T13:30:00Z".parse()?;

    let needs_human = JobOutcome {
        kind: JobOutcomeKind::NeedsHuman,
        recorded_at: t1,
        detail: Some("session idle with review points needing a decision".to_owned()),
    };
    assert!(store.update_outcome_for(&key, &needs_human)?);
    // Repeating NeedsHuman is a no-op.
    assert!(!store.update_outcome_for(&key, &needs_human)?);

    // Transitioning NeedsHuman -> terminal Merged succeeds.
    let merged = JobOutcome {
        kind: JobOutcomeKind::Merged,
        recorded_at: t2,
        detail: Some("pull request observed merged".to_owned()),
    };
    assert!(store.update_outcome_for(&key, &merged)?);
    assert_eq!(store.load()?[0].outcome, Some(merged.clone()));

    // Once terminal, neither another terminal outcome nor NeedsHuman overwrites it.
    let closed = JobOutcome {
        kind: JobOutcomeKind::Closed,
        recorded_at: t3,
        detail: None,
    };
    assert!(!store.update_outcome_for(&key, &closed)?);
    assert!(!store.update_outcome_for(&key, &needs_human)?);
    assert_eq!(store.load()?[0].outcome, Some(merged));
    Ok(())
}

#[test]
fn same_named_repos_from_different_owners_do_not_cross_update_each_other()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let earlier: jiff::Timestamp = "2026-11-19T12:00:00Z".parse()?;
    let newer: jiff::Timestamp = "2026-11-19T13:00:00Z".parse()?;

    // Both alice/app#7 (older) and bob/app#7 (newer) share the exact same
    // `names::pr_session_name`: "app-pr7-address-review".
    let alice_repo = RepoId::new("alice", "app");
    let bob_repo = RepoId::new("bob", "app");
    let shared_session = "app-pr7-address-review".to_owned();
    let alice_job = JobRecord {
        subject: JobSubject::GitHub(WorkItemId::PullRequest {
            repo: alice_repo.clone(),
            number: 7,
        }),
        next_step: NextStep::AddressReview,
        target: alice_repo,
        main_clone: "/home/me/dev/alice/app".into(),
        worktree: "/home/me/dev/alice/app/.claude/worktrees/feature-7".into(),
        branch: "feature-7".to_owned(),
        session: shared_session.clone(),
        launched_at: earlier,
        permission_mode: None,
        outcome: None,
    };
    let bob_job = JobRecord {
        subject: JobSubject::GitHub(WorkItemId::PullRequest {
            repo: bob_repo.clone(),
            number: 7,
        }),
        next_step: NextStep::AddressReview,
        target: bob_repo,
        main_clone: "/home/me/dev/bob/app".into(),
        worktree: "/home/me/dev/bob/app/.claude/worktrees/feature-7".into(),
        branch: "feature-7".to_owned(),
        session: shared_session.clone(),
        launched_at: newer,
        permission_mode: None,
        outcome: None,
    };
    store.record(&alice_job)?;
    store.record(&bob_job)?;

    let abandoned = JobOutcome {
        kind: JobOutcomeKind::Abandoned,
        recorded_at: newer,
        detail: Some("worktree is gone".to_owned()),
    };
    // A bare ambiguous session name refuses to guess and updates neither.
    assert!(!store.update_outcome(&shared_session, &abandoned)?);
    let after_bare = store.load()?;
    assert_eq!(after_bare[0].outcome, None);
    assert_eq!(after_bare[1].outcome, None);

    // Exact JobKey selector updates ONLY alice's older job, leaving bob's newer live job untouched.
    let alice_key = JobKey::of(&alice_job);
    assert!(store.update_outcome(&alice_key.to_selector(), &abandoned)?);
    let loaded = store.load()?;
    assert_eq!(loaded[0].outcome, Some(abandoned.clone()));
    assert_eq!(loaded[1].outcome, None);

    // Even after alice's record already has a terminal outcome, a bare session
    // name is STILL ambiguous across all matching records and must not mutate bob's job.
    let merged = JobOutcome {
        kind: JobOutcomeKind::Merged,
        recorded_at: newer,
        detail: Some("merged".to_owned()),
    };
    assert!(!store.update_outcome(&shared_session, &merged)?);
    let after_second_bare = store.load()?;
    assert_eq!(after_second_bare[0].outcome, Some(abandoned));
    assert_eq!(after_second_bare[1].outcome, None);
    Ok(())
}

#[test]
fn abandoned_outcome_can_reconcile_to_merged_or_closed_but_not_needs_human_or_failed()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let store = FileJobStore::in_state_dir(temp.path());
    let t1: jiff::Timestamp = "2026-11-19T12:30:00Z".parse()?;
    let t2: jiff::Timestamp = "2026-11-19T13:00:00Z".parse()?;
    let t3: jiff::Timestamp = "2026-11-19T13:30:00Z".parse()?;

    let rec_merge = store_record();
    let rec_close = linear_record();
    store.record(&rec_merge)?;
    store.record(&rec_close)?;
    let key_merge = JobKey::of(&rec_merge);
    let key_close = JobKey::of(&rec_close);

    let abandoned = JobOutcome {
        kind: JobOutcomeKind::Abandoned,
        recorded_at: t1,
        detail: Some("worktree is gone".to_owned()),
    };
    assert!(store.update_outcome_for(&key_merge, &abandoned)?);
    assert!(store.update_outcome_for(&key_close, &abandoned)?);

    // Repeating Abandoned, or transitioning back to NeedsHuman / Failed, is refused.
    assert!(!store.update_outcome_for(&key_merge, &abandoned)?);
    assert!(!store.update_outcome_for(
        &key_merge,
        &JobOutcome {
            kind: JobOutcomeKind::NeedsHuman,
            recorded_at: t2,
            detail: None,
        },
    )?);
    assert!(!store.update_outcome_for(
        &key_merge,
        &JobOutcome {
            kind: JobOutcomeKind::Failed,
            recorded_at: t2,
            detail: None,
        },
    )?);

    // Reconciling Abandoned -> Merged and Abandoned -> Closed succeeds.
    let merged = JobOutcome {
        kind: JobOutcomeKind::Merged,
        recorded_at: t2,
        detail: Some("pull request observed merged".to_owned()),
    };
    let closed = JobOutcome {
        kind: JobOutcomeKind::Closed,
        recorded_at: t2,
        detail: Some("pull request observed closed".to_owned()),
    };
    assert!(store.update_outcome_for(&key_merge, &merged)?);
    assert!(store.update_outcome_for(&key_close, &closed)?);
    let loaded = store.load()?;
    assert_eq!(loaded[0].outcome, Some(merged.clone()));
    assert_eq!(loaded[1].outcome, Some(closed.clone()));

    // Once reconciled to Merged or Closed, final outcomes remain immutable.
    assert!(!store.update_outcome_for(
        &key_merge,
        &JobOutcome {
            kind: JobOutcomeKind::Closed,
            recorded_at: t3,
            detail: None,
        },
    )?);
    assert!(!store.update_outcome_for(&key_close, &abandoned)?);
    assert_eq!(store.load()?[0].outcome, Some(merged));
    assert_eq!(store.load()?[1].outcome, Some(closed));
    Ok(())
}
