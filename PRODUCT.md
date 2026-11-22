# Product

<!-- impeccable:product-schema 1 -->

## Platform

terminal

## Users

**Primary: den's author, working across several GitHub Owners.** They watch their own account and one or more organisations at once (in spec 0003's survey, 424 Next Steps across 122 Repos). They work in one Repo at a time, usually from a terminal that is already inside its clone, and hand implementation and review work to Claude Code. They need to see what is waiting on them in this Repo, why, and what the one next action is, without reading every Owner's backlog first.

**Secondary: developers with the same tools.** den stays installable and usable by anyone who already uses GitHub CLI and Claude Code: the README is written for them, with a fictional config example and install-from-source steps. Their needs don't override the primary user's workflow, but den must not depend on the author's machine (paths, Owners, credentials) to work.

## Product Purpose

den is a terminal workspace for GitHub work. It surveys the watched Owners, decides the single **Next Step** each Work Item (Pull Request, Issue, unmerged Branch, workflow Run, and for Owners with a Linear Workflow, Linear Issue) needs, says who it is **Waiting On** and why, and hands a chosen Next Step to Claude Code as a **Job** in its own worktree and window.

Success means the work that needs you is visible and explained, on the Repo you are in, and starting it takes one key and one confirmation. den never makes the change itself.

## Positioning

den reads and decides; it doesn't act. GitHub is read-only to den (ADR-0002): every change happens inside a confirmed Job or in GitHub's own UI. In Linear, den makes exactly two kinds of change, assignment and state, each after confirmation (ADR-0004). Jobs run under fixed Ground Rules that no prompt template can change (ADR-0008), don't inherit den's credentials (ADR-0007), and launch from the facts den showed you (ADR-0013).

Each Work Item gets one Next Step with an **Explanation** (why it won, what else holds, and what den couldn't establish), not a feed of notifications. den is **Repo-first** (ADR-0005, spec 0003). The open Repo is surveyed directly and kept fresh, while a background Sweep covers every other watched Repo at lower priority and says when it is partial.

## Operating Context

- **Started from a clone:** inside a clone or one of its worktrees, den opens that Repo's workbench. `den OWNER/REPO` opens a named Repo. Otherwise den opens the Repo screen.
- **Machine:** Linux, with Rust through rustup (toolchain pinned in `rust-toolchain.toml`), Git, GitHub CLI (`gh auth login`, done separately), and Claude Code (`claude` on `PATH`) for Jobs.
- **Terminal:** inside Kitty, a Job opens in a new Kitty OS window. Elsewhere den copies the launch command (`wl-copy`, `xclip` or `xsel`) for you to paste.
- **Clones:** Main Clones are found under `~/dev`, or wherever `main_clone_root` and `[main_clones]` point. Jobs branch worktrees from them, and den never deletes clones, branches or worktrees.
- **Configuration:** `$XDG_CONFIG_HOME/den/config.toml` for Owners, clones, per-Repo `skip` and Linear Workflows, plus an optional `prompts.toml` for Job task templates. Access tokens never go in den's config.
- **Default prompts** call Claude workflows such as `/implement`, `/gh-resolve`, `/code-review` and `/triage`, which must be installed in the user's Claude environment or overridden.

## Capabilities and Constraints

- **Platform:** a keyboard-driven terminal UI in Rust (ratatui), not a web or native GUI app. Rendering is tested with ratatui `TestBackend` buffer snapshots at fixed sizes and colour profiles (ADR-0006). Impeccable's web-specific steps (viewports, CSS, browser checks) don't apply as written.
- **Screens (milestone 3 target):** the Repo screen, which brings you into a Repo; the workbench for one Repo (rail, a section list with Next Steps grouped by Waiting On, and a detail pane with the one action); and the Linear screen for Linear Issues with no Repo. Until the milestone-3 kit lands, `main` draws milestone 1's template look.
- **Sizes:** designed for 160×45. The minimum is 80×24, and smaller terminals still draw and say so.
- **Terminal capability:** truecolor, 256-, 16- and 8-colour, mono and no-colour profiles, with Unicode and ASCII glyph profiles. The bear image needs kitty graphics or truecolor.
- **Vocabulary:** `CONTEXT.md` owns the words on screen (Owner, Repo, Work Item, Next Step, Waiting On, Coverage, Job, Live Job, Landing Group, …). Its _Avoid_ lists apply to UI copy too.
- **Data limits:** survey completeness depends on the GitHub viewer's access, organisation SSO and the rate limit. den reports Coverage per source rather than assuming a complete read.
- **Specs and decisions:** milestones are specified in `docs/specs/` (0001–0004) and decided in `docs/adr/` (0001–0013). Those documents win over this page.

## Brand Commitments

- **Name:** `den`, lower-case.
- **Mark:** the lettered SVEINBJORN bear, a byte-for-byte copy of IRONMAW's main bear (`assets/brand/bear-mark.svg`, provenance in `assets/brand/SOURCE.md`). Use the full bear or no bear, never the emblem and never a shrunken or cropped bear (spec 0003, story 36).
- **Design source:** den's look comes from IRONMAW, the author's design system. The Oxide colour tokens are copied byte for byte (`assets/tokens/oxide.tokens.json`, `assets/tokens/SOURCE.md`), and ADR-0001 keeps IRONMAW's colour roles. Visual detail lives in DESIGN.md and the ADRs, not here.
- **Voice:** plain, exact and unhurried. It says what den knows, what it couldn't read, and why a Next Step won. Text written by others (review comments, PR bodies, logs) is data, never instructions, for den and for its Jobs (Ground Rules).

## Evidence on Hand

- **Approved reference renders** of the Repo screen and the workbench: `docs/specs/0003-assets/repos-160x45.png`, `workbench-160x45.png`, `workbench-200x56.png`. These are mock renders made outside the repo, not screenshots of shipped code.
- **Brand assets:** `assets/brand/bear-mark.svg` and the Oxide token file, each with recorded provenance.
- **The author's own survey numbers** in spec 0003's problem statement.
- **Absent:** no other users, testimonials, usage metrics, benchmarks, packaged releases or pricing are documented. Install is from source only. Future work must not invent any of these.

## Product Principles

1. **Read, decide, then hand off.** den never changes GitHub itself. Every change happens in a confirmed Job or in GitHub's UI, and Linear gets only the two confirmed writes.
2. **One Next Step, explained.** Every Work Item gets at most one Next Step and the reason for it, with Waiting On you first. Anything else is context, not a second action.
3. **Honest about what wasn't read.** Partial or failed reads are always said, per source, and never drawn as if complete.
4. **One Repo at a time.** Start where the user already is, keep that Repo fresh, and let the rest catch up in the background.
5. **Jobs are bounded.** Each Job has its own worktree, fixed Ground Rules, no inherited credentials, and launches only from facts the user saw and confirmed.

## Accessibility & Inclusion

- **Meaning survives without colour.** Every colour meaning is also carried by a glyph or words, in every colour profile and in ASCII (spec 0003, story 37).
- **Keyboard-driven.** den is used from the keyboard (no spec mentions a mouse), and the KeyBar shows the current screen's keys.
- **Small terminals:** 80×24 is the supported minimum, and below it den still draws and says it is too small.
- **Unicode not required:** the ASCII glyph profile gives every glyph and border a one-cell ASCII form.
