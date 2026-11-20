//! The interactive runtime's background worker: Effects it cannot take yet
//! wait, in order, instead of being dropped.

// Test code: helpers outside #[test] fns may fail loudly too (clippy.toml covers only #[test]).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use den::{
    app::{Effect, Event, SurveyId},
    domain::{Observation, upstream::UpstreamTargets},
    ports::{GitHubSource, Ports, SurveyFailure, SurveyRequest},
    runtime::Worker,
};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};
use support::{
    build::{now, repo_id},
    fakes::{FakeGitHub, FakeUpstreams, ports},
};

/// More Effects than the worker's queue holds, so some must wait.
const MORE_THAN_THE_QUEUE: usize = 40;
/// How long the test waits for the worker before failing.
const WAIT_SECS: u64 = 5;

/// A GitHub whose survey runs until the test releases it, as a slow survey would.
struct HeldSurvey {
    started: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
}

impl GitHubSource for HeldSurvey {
    fn survey(&self, _: &SurveyRequest) -> Result<Observation, SurveyFailure> {
        self.started.lock().unwrap().send(()).unwrap();
        self.release.lock().unwrap().recv().ok();
        Err(SurveyFailure::NotLoggedIn {
            detail: "released".to_owned(),
        })
    }
}

/// While a slow survey holds the worker, more Effects arrive than its queue
/// holds (Codex review on #42: a dropped `InspectLaunch` left a sheet
/// Inspecting for good). None is refused or lost: once the survey ends, every
/// one is performed, in the order the App emitted them.
#[test]
fn effects_beyond_the_workers_queue_wait_and_run_in_order() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let upstreams = Arc::new(FakeUpstreams::default());
    let ports = Ports {
        github: Arc::new(HeldSurvey {
            started: Mutex::new(started_tx),
            release: Mutex::new(release_rx),
        }),
        upstreams: upstreams.clone(),
        ..ports(Arc::new(FakeGitHub::answering([])), now())
    };
    let mut worker = Worker::start(ports);
    worker
        .submit(Effect::Survey {
            id: SurveyId(0),
            request: SurveyRequest {
                owners: vec!["octo".to_owned()],
                upstreams: UpstreamTargets::default(),
            },
        })
        .unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(WAIT_SECS))
        .expect("the survey started on the worker");

    // Distinct choices, so the order they are stored in shows.
    let choices: Vec<UpstreamTargets> = (0..MORE_THAN_THE_QUEUE)
        .map(|n| UpstreamTargets::new([repo_id(&format!("octo/app{n}"))]))
        .collect();
    for upstreams in &choices {
        worker
            .submit(Effect::StoreUpstreams {
                upstreams: upstreams.clone(),
            })
            .expect("a busy worker still takes the Effect");
    }
    release_tx.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(WAIT_SECS);
    let mut stored = 0;
    while stored < MORE_THAN_THE_QUEUE {
        assert!(
            Instant::now() < deadline,
            "only {stored} of {MORE_THAN_THE_QUEUE} choices were stored"
        );
        worker.flush().unwrap();
        stored += worker
            .finished()
            .filter(|e| matches!(e, Event::UpstreamsStored { .. }))
            .count();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(upstreams.stored(), choices);
    assert_eq!(worker.waiting(), 0);
}
