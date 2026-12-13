//! The survey round authorized by a Job confirmation (#104), shared with Land.

use super::{App, Effect, LogLevel, OverlayState, Sheet, SheetState};
use crate::domain::{LinearSourceKind, Source, SourceKind, SourceState, WorkItemId, WorkItemKind};
use jiff::Timestamp;

impl App {
    pub(super) fn check_job(&mut self, sheet: &mut Sheet) -> Vec<Effect> {
        if self.running.is_some()
            || self.linear_running.is_some()
            || self.member_states_running.is_some()
        {
            sheet.notice = Some(
                "A survey is still running; wait, then press Enter to check the Job again"
                    .to_owned(),
            );
            return Vec::new();
        }
        let effects = self.refresh();
        sheet.confirmation = self.running;
        effects
    }

    pub(in crate::app) fn finish_job_check(&mut self) -> Vec<Effect> {
        if self.running.is_some()
            || self.linear_running.is_some()
            || self.member_states_running.is_some()
        {
            return Vec::new();
        }
        let Some(OverlayState::Launch(sheet)) = &self.overlay else {
            return Vec::new();
        };
        let Some(round) = sheet.confirmation else {
            return Vec::new();
        };
        let problem = if self.next_survey != round.0 + 1 {
            Some("the confirmation's survey was replaced".to_owned())
        } else if let Some(failure) = &self.failure {
            Some(format!("GitHub: {failure}"))
        } else {
            self.confirmation_problem(sheet)
        };
        let Some(OverlayState::Launch(mut sheet)) = self.overlay.take() else {
            return Vec::new();
        };
        sheet.confirmation = None;
        let effects = if let Some(problem) = problem {
            sheet.notice = Some(format!(
                "Not launched: the fresh Job check could not read every required source: {problem}; press Enter to retry or Esc to cancel"
            ));
            Vec::new()
        } else {
            sheet.observed_at = self.confirmation_observed_at(&sheet);
            sheet.notice = None;
            match &sheet.state {
                SheetState::ReopenReady { .. } => self.reopen_checked(&mut sheet),
                _ => self.launch(&mut sheet),
            }
        };
        self.overlay = Some(OverlayState::Launch(sheet));
        effects
    }

    fn confirmation_items(&self, sheet: &Sheet) -> Vec<WorkItemId> {
        let decision = self.decision_of(&sheet.item);
        let mut items: Vec<_> = std::iter::once(sheet.item.clone())
            .chain(
                decision
                    .into_iter()
                    .flat_map(|d| d.landing.members.iter().map(|m| m.pr.id())),
            )
            .collect();
        if let SheetState::ReopenReady { plan } = &sheet.state
            && let Some(group) = plan.job.subject.landing_group()
        {
            items.push(group.issue.clone());
            items.extend(group.members.iter().map(|member| member.pr.id()));
        }
        items
    }

    /// Required lists cannot disappear from coverage and thereby pass an empty check.
    fn confirmation_sources(&self, sheet: &Sheet) -> Vec<Source> {
        let mut sources = vec![Source::Viewer];
        for item in self.confirmation_items(sheet) {
            if let Some(shown) = &self.shown {
                sources.extend(
                    shown
                        .observation
                        .coverage
                        .applicable_to(&item)
                        .into_iter()
                        .map(|e| e.source),
                );
            }
            if let Some(repo) = item.repo() {
                for kind in [SourceKind::Repos, SourceKind::for_work_item(item.kind())] {
                    sources.push(Source::Repo {
                        repo: repo.clone(),
                        kind,
                    });
                }
                if item.kind() == WorkItemKind::Branch {
                    sources.push(Source::Repo {
                        repo: repo.clone(),
                        kind: SourceKind::PullRequests,
                    });
                }
            }
            // PR prompts and Land eligibility depend on attachments, including new ones.
            if matches!(
                item.kind(),
                WorkItemKind::PullRequest | WorkItemKind::LinearIssue
            ) && let Ok(config) = &self.config
                && let Some(workflow) = config.linear_workflow(item.owner())
            {
                sources.extend(
                    workflow
                        .linear_sources()
                        .into_iter()
                        .filter(|kind| {
                            *kind != LinearSourceKind::TeamStates || sheet.linear.is_some()
                        })
                        .map(|kind| Source::Owner {
                            owner: workflow.owner.clone(),
                            kind: SourceKind::Linear(kind),
                        }),
                );
            }
        }
        let target = match &sheet.state {
            SheetState::Ready { plan, .. } => Some(&plan.target.repo),
            SheetState::ReopenReady { plan } => Some(&plan.job.target),
            _ => None,
        };
        // A GitHub fork's Repo read includes its Upstream metadata, even when
        // that Upstream's Owner is unwatched. Linear Jobs choose their own Repo.
        if sheet.item.repo().is_none()
            && let Some(repo) = target
        {
            sources.push(Source::Repo {
                repo: repo.clone(),
                kind: SourceKind::Repos,
            });
        }
        sources.sort();
        sources.dedup();
        sources
    }

    fn confirmation_problem(&self, sheet: &Sheet) -> Option<String> {
        let Some(shown) = &self.shown else {
            return Some("no Observation was read".to_owned());
        };
        // The adapter leaves this list's completeness on the PR: only Workflow
        // rules use it, so it is not a failure of GitHub's common detail source.
        for item in self.confirmation_items(sheet) {
            if self
                .config
                .as_ref()
                .is_ok_and(|c| c.linear_workflow(item.owner()).is_some())
                && let Some(pr) = shown
                    .observation
                    .pull_requests
                    .iter()
                    .find(|pr| pr.id() == item)
                && pr
                    .details
                    .as_ref()
                    .is_some_and(|d| !d.latest_reviews_with_comments.complete)
            {
                return Some(format!("GitHub latest reviews of {item}: incomplete"));
            }
        }
        let coverage = &shown.observation.coverage;
        self.confirmation_sources(sheet)
            .into_iter()
            .find_map(|source| {
                let state = match &source {
                    Source::Repo { repo, kind } => {
                        if coverage.read_completely(repo, *kind) {
                            return None;
                        }
                        coverage.applicable_to_repo(repo).into_iter().find_map(|e| {
                            match &e.source {
                                Source::Repo { kind: k, .. } | Source::Owner { kind: k, .. }
                                    if k == kind =>
                                {
                                    Some(&e.state)
                                }
                                _ => None,
                            }
                        })
                    }
                    _ => coverage
                        .entries()
                        .iter()
                        .find(|e| e.source.same(&source))
                        .map(|e| &e.state),
                };
                if state.is_some_and(SourceState::is_complete) {
                    return None;
                }
                Some(format!(
                    "{}{}: {}",
                    if source.is_linear() { "" } else { "GitHub " },
                    source.label(),
                    state.map_or_else(|| "not read".to_owned(), SourceState::describe)
                ))
            })
    }

    pub(super) fn confirmation_observed_at(&self, sheet: &Sheet) -> Option<Timestamp> {
        let shown = self.shown.as_ref()?;
        self.confirmation_sources(sheet)
            .iter()
            .map(|source| {
                let fresh = if source.is_linear() {
                    shown
                        .observation
                        .linear
                        .observed_at
                        .unwrap_or(shown.observation.observed_at)
                } else {
                    shown.observation.observed_at
                };
                // An explicit Repo result dates itself; a carried Owner can
                // describe other Repos that were not refreshed in that read.
                let carried = if matches!(source, Source::Repo { .. })
                    && shown
                        .observation
                        .coverage
                        .entries()
                        .iter()
                        .any(|e| e.source.same(source))
                {
                    shown
                        .carried
                        .iter()
                        .find(|c| c.source.same(source))
                        .map(|c| c.observed_at)
                } else {
                    shown.carried_since(source)
                };
                carried.map_or(fresh, |old| old.min(fresh))
            })
            .min()
    }

    fn reopen_checked(&self, sheet: &mut Sheet) -> Vec<Effect> {
        let SheetState::ReopenReady { plan } = &sheet.state else {
            return Vec::new();
        };
        let mut plan = plan.clone();
        let settings = self.reopen_settings(&plan.job);
        if plan.project_settings != settings {
            plan.project_settings = settings;
            plan.command = crate::handoff::command::display(&plan.window, &plan.window_command());
            sheet.state = SheetState::ReopenReady { plan };
            sheet.notice = Some(
                "Not reopened: project settings changed; check the command and press Enter again"
                    .to_owned(),
            );
            return Vec::new();
        }
        let effects = vec![
            Effect::log(
                LogLevel::Info,
                format!(
                    "launch sheet {} reopening {} in {} (session {})",
                    sheet.id.0,
                    sheet.item,
                    plan.job.worktree.display(),
                    plan.job.session
                ),
            ),
            Effect::Reopen {
                id: sheet.id,
                plan: plan.clone(),
            },
        ];
        sheet.state = SheetState::Reopening { plan };
        effects
    }
}
