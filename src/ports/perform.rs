//! Carrying out one Effect through the ports. Shared by `main`'s background
//! worker and the seam-2 test harness, so tests exercise the same wiring.

use super::{LinearWriteKind, Ports};
use crate::{
    app::{Effect, Event},
    handoff,
};
use std::time::Duration;

/// Performs `effect` and returns the events it produced (none for effects the
/// caller handles itself, such as Quit and Log).
pub fn perform(effect: &Effect, ports: &Ports) -> Vec<Event> {
    match effect {
        Effect::Survey { id, request } => {
            let outcome = ports.github.survey(request).map(Box::new);
            vec![Event::SurveyFinished {
                id: *id,
                outcome,
                now: ports.clock.now(),
            }]
        }
        Effect::ReadMemberStates { id, request } => vec![Event::MemberStatesRead {
            id: *id,
            read: Box::new(ports.github.member_states(request)),
            now: ports.clock.now(),
        }],
        Effect::SurveyLinear { id, request } => vec![Event::LinearSurveyFinished {
            id: *id,
            survey: Box::new(ports.linear.survey(request)),
            now: ports.clock.now(),
        }],
        Effect::LoadCache => vec![Event::CacheLoaded {
            outcome: ports.cache.load().map(|c| c.map(Box::new)),
        }],
        Effect::StoreCache { cached } => vec![Event::CacheStored {
            outcome: ports.cache.store(cached),
        }],
        Effect::InspectLaunch { id, request } => vec![Event::LaunchInspected {
            id: *id,
            view: Box::new(handoff::inspect(
                request,
                ports.workspace.as_ref(),
                ports.launcher.as_ref(),
                ports.jobs.as_ref(),
            )),
        }],
        Effect::Launch { id, plan } => vec![Event::LaunchFinished {
            id: *id,
            report: Box::new(handoff::execute(
                plan,
                ports.workspace.as_ref(),
                ports.launcher.as_ref(),
                ports.jobs.as_ref(),
                ports.clock.now(),
            )),
        }],
        Effect::CheckJobs => vec![Event::JobsChecked {
            outcome: ports
                .jobs
                .load()
                .map(|jobs| {
                    Box::new(handoff::live::check_jobs(
                        &jobs,
                        ports.workspace.as_ref(),
                        Duration::from_secs(handoff::live::JOB_CHECK_BUDGET_SECS),
                    ))
                })
                .map_err(|e| e.to_string()),
        }],
        Effect::RecordJobOutcome { session, outcome } => {
            if let Err(error) = ports.jobs.update_outcome(session, outcome) {
                tracing::warn!(session = %session, %error, "could not record Job outcome");
            }
            Vec::new()
        }
        Effect::Reopen { id, plan } => vec![Event::LaunchFinished {
            id: *id,
            report: Box::new(handoff::live::reopen(
                plan,
                ports.workspace.as_ref(),
                ports.launcher.as_ref(),
            )),
        }],
        Effect::FocusJobWindow { session, worktree } => {
            let Some(control) = ports.terminal_control.as_ref() else {
                return vec![Event::Notice {
                    message: "Kitty remote control is unavailable (KITTY_LISTEN_ON is unset)"
                        .to_owned(),
                }];
            };
            let windows = match control.list_windows() {
                Ok(windows) => windows,
                Err(error) => {
                    return vec![Event::Notice {
                        message: format!("Could not list Kitty windows: {error}"),
                    }];
                }
            };
            let Some(win) = crate::launcher::find_job_window(&windows, session, worktree) else {
                return vec![Event::Notice {
                    message: format!(
                        "No open Kitty window found for Job {session} ({})",
                        worktree.display()
                    ),
                }];
            };
            match control.focus_window(&win.id.to_string()) {
                Ok(()) => Vec::new(),
                Err(error) => vec![Event::Notice {
                    message: format!("Could not focus Kitty window: {error}"),
                }],
            }
        }
        Effect::SendJobText {
            session,
            worktree,
            text,
        } => {
            let Some(control) = ports.terminal_control.as_ref() else {
                return vec![Event::Notice {
                    message: "Kitty remote control is unavailable (KITTY_LISTEN_ON is unset)"
                        .to_owned(),
                }];
            };
            let windows = match control.list_windows() {
                Ok(windows) => windows,
                Err(error) => {
                    return vec![Event::Notice {
                        message: format!("Could not list Kitty windows: {error}"),
                    }];
                }
            };
            let Some(win) = crate::launcher::find_job_window(&windows, session, worktree) else {
                return vec![Event::Notice {
                    message: format!(
                        "No open Kitty window found for Job {session} ({})",
                        worktree.display()
                    ),
                }];
            };
            match control.send_text(&win.id.to_string(), text) {
                Ok(()) => Vec::new(),
                Err(error) => vec![Event::Notice {
                    message: format!("Could not send text to Kitty window: {error}"),
                }],
            }
        }
        Effect::ReadLinearIssue { id, request } => vec![Event::LinearIssueRead {
            id: *id,
            read: Box::new(ports.linear.read_issue(request)),
        }],
        Effect::AssignLinearIssue { id, request } => vec![Event::LinearWriteFinished {
            id: *id,
            write: LinearWriteKind::AssignToViewer,
            outcome: Box::new(ports.linear_writer.assign_to_viewer(request)),
        }],
        Effect::MoveLinearIssue { id, request, state } => vec![Event::LinearWriteFinished {
            id: *id,
            write: LinearWriteKind::MoveState,
            outcome: Box::new(ports.linear_writer.move_state(request, state)),
        }],
        Effect::StoreUpstreams { upstreams } => vec![Event::UpstreamsStored {
            outcome: ports.upstreams.store(upstreams),
        }],
        Effect::CopyToClipboard { item, text } => vec![Event::Copied {
            item: item.clone(),
            outcome: ports
                .launcher
                .copy_to_clipboard(text)
                .map_err(|e| e.to_string()),
        }],
        Effect::Quit | Effect::Log(_) => Vec::new(),
    }
}
