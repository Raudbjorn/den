//! PROTOTYPE: fake survey, already sorted the way den will sort it
//! (Waiting On: you > nobody > someone else, then kind order, then recency).

use crepuscularity_tui::{TemplateContext, TemplateValue};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    You,
    Nobody,
    SomeoneElse,
}

pub struct Step {
    pub glyph: &'static str,
    pub kind: &'static str,
    pub repo: &'static str,
    pub reference: &'static str,
    pub title: &'static str,
    pub waiting: Waiting,
    pub waiting_label: &'static str,
    pub age: &'static str,
    pub checks: &'static str,
    pub comment: &'static str,
    pub live_job: Option<&'static str>,
    pub fork_upstream: Option<&'static str>,
    pub archived: bool,
    pub branch: &'static str,
    pub prompt: &'static str,
}

pub const STEPS: &[Step] = &[
    Step { glyph: "✗", kind: "Fix CI", repo: "Raudbjorn/bones", reference: "run 8812 · main", title: "clippy fails on main after toolchain bump", waiting: Waiting::You, waiting_label: "you", age: "2h", checks: "main ✗ clippy · ✓ test · ✓ fmt", comment: "—", live_job: None, fork_upstream: None, archived: false, branch: "fix_ci-on-main", prompt: "/diagnosing-bugs https://github.com/Raudbjorn/bones/actions/runs/8812 (log tail attached)" },
    Step { glyph: "⇄", kind: "Resolve conflicts", repo: "massif-network/platform", reference: "PR #214", title: "feat: support updating user jwt on new org", waiting: Waiting::You, waiting_label: "you", age: "5h", checks: "blocked · conflicts with main in 3 files", comment: "@hrafn: rebased main has the new org model, please pick it up", live_job: None, fork_upstream: None, archived: false, branch: "feat_support-updating-user-jwt-on-new-org", prompt: "Rebase PR #214 onto main and resolve conflicts by intent." },
    Step { glyph: "✎", kind: "Address review", repo: "Raudbjorn/AstroMap", reference: "PR #57", title: "QA pass on the star catalogue loader", waiting: Waiting::You, waiting_label: "you", age: "1d", checks: "✓ 6/6 passing · 4 unresolved threads", comment: "@coderabbit: loader retries without backoff; consider a bounded retry", live_job: Some("Live Job · launched 1h ago"), fork_upstream: None, archived: false, branch: "qa_star-catalogue", prompt: "/gh-resolve 57" },
    Step { glyph: "⇥", kind: "Merge", repo: "Raudbjorn/design-system", reference: "PR #33", title: "fix: survivors from the PR33 review sweep", waiting: Waiting::You, waiting_label: "you", age: "3h", checks: "✓ 9/9 passing · approved · mergeable", comment: "@kari: LGTM", live_job: None, fork_upstream: None, archived: false, branch: "fix_pr33-survivors", prompt: "Verify and merge PR #33." },
    Step { glyph: "◉", kind: "Review", repo: "massif-network/web", reference: "PR #301", title: "fix: images fail to load behind the R2 proxy", waiting: Waiting::You, waiting_label: "you (core)", age: "6h", checks: "✓ 4/4 passing · review requested from @massif-network/core", comment: "—", live_job: None, fork_upstream: None, archived: false, branch: "fix_images-fail-to-load", prompt: "/code-review https://github.com/massif-network/web/pull/301" },
    Step { glyph: "▸", kind: "Implement", repo: "AldaOryggi/vakt", reference: "#12", title: "Rotate API keys monthly", waiting: Waiting::You, waiting_label: "you", age: "2d", checks: "labels: security, ready", comment: "—", live_job: None, fork_upstream: None, archived: false, branch: "feat_rotate-api-keys", prompt: "/implement https://github.com/AldaOryggi/vakt/issues/12" },
    Step { glyph: "?", kind: "Triage", repo: "AldaOryggi/vakt", reference: "#15", title: "Login spinner never stops on slow networks", waiting: Waiting::Nobody, waiting_label: "nobody", age: "1d", checks: "no labels · no assignee", comment: "—", live_job: None, fork_upstream: None, archived: false, branch: "—", prompt: "/triage https://github.com/AldaOryggi/vakt/issues/15" },
    Step { glyph: "⇡", kind: "Open PR", repo: "Raudbjorn/cesaryuan-warp-refined", reference: "fix_tab-titles", title: "3 commits ahead of main, no PR", waiting: Waiting::Nobody, waiting_label: "nobody", age: "4d", checks: "fork · 3 ahead of fork main", comment: "—", live_job: None, fork_upstream: Some("cesaryuan/warp-refined"), archived: false, branch: "fix_tab-titles", prompt: "Open a PR for fix_tab-titles against this fork's main." },
    Step { glyph: "✂", kind: "Prune or revive", repo: "massif-network/legacy-api", reference: "feat_old-auth", title: "Stale Branch, 11 commits ahead", waiting: Waiting::Nobody, waiting_label: "nobody", age: "92d", checks: "archived repo", comment: "—", live_job: None, fork_upstream: None, archived: true, branch: "feat_old-auth", prompt: "—" },
    Step { glyph: "✎", kind: "Address review", repo: "massif-network/web", reference: "PR #298", title: "chore: bump dependencies", waiting: Waiting::SomeoneElse, waiting_label: "@dagny", age: "2d", checks: "✓ 4/4 passing · changes requested", comment: "you: lockfile drift in pnpm-lock, please regenerate", live_job: None, fork_upstream: None, archived: false, branch: "chore_bump-deps", prompt: "/gh-resolve 298" },
    Step { glyph: "◌", kind: "Finish draft", repo: "massif-network/platform", reference: "PR #220", title: "wip: org switcher", waiting: Waiting::SomeoneElse, waiting_label: "@kari", age: "3d", checks: "draft", comment: "—", live_job: None, fork_upstream: None, archived: false, branch: "wip_org-switcher", prompt: "Finish draft PR #220." },
];

/// (name, count, icon, is_owner_header, dim)
pub const SIDEBAR: &[(&str, &str, &str, bool, bool)] = &[
    ("ALL", "11", "", true, false),
    ("RAUDBJORN", "", "", true, false),
    ("bones", "1", "▪", false, false),
    ("AstroMap", "1", "▪", false, false),
    ("design-system", "1", "▪", false, false),
    ("cesaryuan-warp-refined", "1", "⑂", false, false),
    ("MASSIF-NETWORK", "", "", true, false),
    ("platform", "2", "▪", false, false),
    ("web", "2", "▪", false, false),
    ("legacy-api", "1", "▣", false, false),
    ("roadmap", "—", "▦", false, true),
    ("ALDAORYGGI", "", "", true, false),
    ("vakt", "2", "▪", false, false),
];

pub const SCOPES: [&str; 4] = ["all", "Raudbjorn", "massif-network", "AldaOryggi"];

/// "NEXT STEPS" -> "N E X T   S T E P S": IRONMAW's tracked uppercase label.
pub fn tracked(s: &str) -> String {
    s.to_uppercase()
        .split(' ')
        .map(|w| w.chars().map(String::from).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("   ")
}

fn item(pairs: &[(&str, TemplateValue)]) -> TemplateContext {
    let mut c = TemplateContext::default();
    for (k, v) in pairs {
        c.set(*k, v.clone());
    }
    c
}

fn s(v: &str) -> TemplateValue {
    TemplateValue::Str(v.to_string())
}

fn b(v: bool) -> TemplateValue {
    TemplateValue::Bool(v)
}

pub struct UiState {
    pub selected: usize,
    pub sidebar_selected: usize,
    pub upstream: bool,
    pub empty: bool,
    pub status: String,
}

pub fn context(st: &UiState, views_override: &str, capacity: usize) -> TemplateContext {
    // Window of rows around the selection; den does this in Rust, not in the template.
    let start = st.selected.saturating_sub(capacity.saturating_sub(1));
    let end = (start + capacity).min(STEPS.len());
    let mut ctx = TemplateContext::default();
    let mut vf = std::collections::HashMap::new();
    vf.insert("templates/views.crepus".to_string(), views_override.to_string());
    ctx.virtual_files = std::sync::Arc::new(vf);

    ctx.set("brand", "D E N");
    ctx.set("freshness", "as of 14:02 · refreshing…");
    ctx.set("label_repos", " R E P O S ");
    ctx.set("label_steps", " N E X T   S T E P S ");
    ctx.set("label_detail", " D E T A I L ");
    ctx.set("label_review", tracked("latest review"));
    ctx.set("label_launch", " L A U N C H   J O B ");
    ctx.set("label_prompt", tracked("prompt"));
    ctx.set("summary", "YOU 6  ·  NOBODY 3  ·  ELSE 2");
    ctx.set("status", st.status.clone());
    ctx.set("splash_sub", "surveying 4 owners · 161 repos");
    ctx.set("empty_sub", "6 items wait on someone else · r to refresh");

    let scopes = SCOPES
        .iter()
        .enumerate()
        .map(|(i, l)| {
            item(&[
                ("label", s(l)),
                ("tab", s(&format!("{l:<15}"))),
                ("seg", s(&format!("{:^16}", l))),
                ("active", b(i == 0)),
            ])
        })
        .collect();
    ctx.set("scopes", TemplateValue::List(scopes));

    let repos = SIDEBAR
        .iter()
        .enumerate()
        .map(|(i, (name, count, icon, owner, dim))| {
            let label = if *owner { tracked(name) } else { name.to_string() };
            item(&[
                ("name", s(&label)),
                ("count", s(count)),
                ("icon", s(icon)),
                ("is_owner", b(*owner)),
                ("dim", b(*dim)),
                ("selected", b(i == st.sidebar_selected)),
            ])
        })
        .collect();
    ctx.set("repos", TemplateValue::List(repos));

    // Flat rows for variants A/B; grouped rows (with headers) for variant C.
    let mut steps = Vec::new();
    let mut grouped = Vec::new();
    let mut last_group: Option<Waiting> = None;
    for (i, st_) in STEPS.iter().enumerate() {
        if (start..end).contains(&i) {
            let fields = [
                ("glyph", s(st_.glyph)),
                ("kind", s(st_.kind)),
                ("repo", s(st_.repo)),
                ("ref", s(st_.reference)),
                ("title", s(st_.title)),
                ("waiting", s(st_.waiting_label)),
                ("age", s(st_.age)),
                ("selected", b(i == st.selected)),
                ("you", b(st_.waiting == Waiting::You)),
                ("dim", b(st_.waiting == Waiting::SomeoneElse)),
                ("archived", b(st_.archived)),
                ("live", b(st_.live_job.is_some())),
                ("flag", s(if st_.archived { "▣" } else if st_.fork_upstream.is_some() { "⑂" } else if st_.live_job.is_some() { "◆" } else { " " })),
                ("is_group", b(false)),
            ];
            if last_group != Some(st_.waiting) {
                let (label, n) = match st_.waiting {
                    Waiting::You => ("you", 6),
                    Waiting::Nobody => ("nobody", 3),
                    Waiting::SomeoneElse => ("someone else", 2),
                };
                grouped.push(item(&[
                    ("is_group", b(true)),
                    ("label", s(&format!("{}  {n}", tracked(label)))),
                    ("group_you", b(st_.waiting == Waiting::You)),
                    ("group_dim", b(st_.waiting == Waiting::SomeoneElse)),
                ]));
                last_group = Some(st_.waiting);
            }
            steps.push(item(&fields));
            grouped.push(item(&fields));
        }
    }
    ctx.set("steps", TemplateValue::List(steps));
    ctx.set("grouped", TemplateValue::List(grouped));

    let d = &STEPS[st.selected];
    ctx.set("d_ref", format!("{} · {}", d.repo, d.reference));
    ctx.set("d_title", d.title);
    ctx.set("d_kind", d.kind);
    ctx.set("d_waiting", d.waiting_label);
    ctx.set("d_checks", d.checks);
    ctx.set("d_comment", d.comment);
    ctx.set("d_job", d.live_job.unwrap_or("no Live Job"));
    ctx.set("d_launchable", !d.archived);
    ctx.set("d_blocked", "archived · unarchive on GitHub first");
    ctx.set("d_fork", d.fork_upstream.is_some());

    let wt_name = d.branch;
    ctx.set("s_branch", d.branch);
    ctx.set("s_upstream", st.upstream && d.fork_upstream.is_some());
    ctx.set("s_upstream_repo", d.fork_upstream.unwrap_or("—"));
    ctx.set("s_fork_repo", d.repo);
    ctx.set("s_is_fork", d.fork_upstream.is_some());
    let clone = d.repo.split('/').nth(1).unwrap_or(d.repo);
    ctx.set("s_path", format!("~/dev/{clone}/.claude/worktrees/{wt_name}"));
    ctx.set("s_path_status", "✓ Main Clone ~/dev/".to_string() + clone + " · writable · worktree is new");
    ctx.set("s_prompt", d.prompt);
    ctx.set("s_name", format!("{} {} · {}", d.repo, d.reference, d.kind));
    ctx
}
