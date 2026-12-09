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
            match ports.jobs.update_outcome(session, outcome) {
                Ok(_) => Vec::new(),
                Err(error) => {
                    tracing::warn!(session = %session, %error, "could not record Job outcome");
                    vec![Event::JobOutcomeRecordFailed {
                        session: session.clone(),
                        kind: outcome.kind,
                        error: error.to_string(),
                    }]
                }
            }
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
            let (control, win_id) = match resolve_job_window(ports, session, worktree, true) {
                Ok(found) => found,
                Err(message) => return vec![Event::Notice { message }],
            };
            match control.focus_window(&win_id.to_string()) {
                Ok(()) => Vec::new(),
                Err(error) => vec![Event::Notice {
                    message: format!("Could not focus Kitty window: {error}"),
                }],
            }
        }
        Effect::SendJobText {
            id,
            session,
            worktree,
            text,
        } => {
            let (control, win_id) = match resolve_job_window(ports, session, worktree, false) {
                Ok(found) => found,
                Err(message) => {
                    return vec![Event::SteeringFinished {
                        id: *id,
                        error: Some(message),
                        pre_delivery: true,
                    }];
                }
            };
            match control.send_text(&win_id.to_string(), session, text) {
                Ok(()) => vec![Event::SteeringFinished {
                    id: *id,
                    error: None,
                    pre_delivery: false,
                }],
                Err(error) => {
                    let delivered = error.detail.contains("text was delivered");
                    let pre_delivery = !delivered && is_pre_delivery_send_error(&error.detail);
                    let message = if delivered {
                        format!("Steering incomplete: {error}")
                    } else {
                        format!("Could not send text to Kitty window: {error}")
                    };
                    vec![Event::SteeringFinished {
                        id: *id,
                        error: Some(message),
                        pre_delivery,
                    }]
                }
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

fn is_pre_delivery_send_error(detail: &str) -> bool {
    detail.contains("invalid kitty window id")
        || detail.contains("could not verify kitty window")
        || detail.contains("is no longer open")
        || detail.contains("refusing to target")
        || detail.contains("is no longer running Claude session")
        || detail.contains("was not found on PATH")
        || detail.contains("could not be started:")
}

fn resolve_job_window<'a>(
    ports: &'a Ports,
    session: &str,
    worktree: &std::path::Path,
    allow_cwd_fallback: bool,
) -> Result<(&'a dyn super::TerminalControl, u64), String> {
    let Some(control) = ports.terminal_control.as_deref() else {
        return Err(crate::launcher::kitty_unavailable_notice_with(
            &ports.launcher.window_mode(),
            |name| std::env::var_os(name),
        ));
    };
    let windows = control
        .list_windows()
        .map_err(|error| format!("Could not list Kitty windows: {error}"))?;
    let win = if allow_cwd_fallback {
        crate::launcher::find_job_window(&windows, session, worktree)
    } else {
        crate::launcher::find_job_window_for_steer(&windows, session, worktree)
    };
    let Some(win) = win else {
        return Err(format!(
            "No open Kitty window found for Job {session} ({})",
            worktree.display()
        ));
    };
    Ok((control, win.id))
}
