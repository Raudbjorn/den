#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod support;

use den::{
    app::{Event, Key},
    config::Config,
    ui::{Theme, frame},
};
use ratatui::{buffer::Buffer, layout::Rect};
use raudbjorn_tui::profile::{ColorProfile, GlyphProfile, TerminalProfile};
use std::{collections::BTreeMap, path::PathBuf};
use support::{
    build::{ME, ObservationBuilder, issue, pr},
    harness::Harness,
};


fn sheet_open((cols, rows): (u16, u16)) -> Harness {
    let config = Config {
        owners: vec!["octo".to_owned()],
        main_clone_root: Some(PathBuf::from("/home/me/dev")),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: Vec::new(),
    };
    let mut harness = Harness::new(Ok(config));
    harness.send(Event::Resized { cols, rows });
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .repo("octo/app")
        .pull_request(pr("octo/app", 7).author(ME).changes_requested())
        .build()));
    harness.start();
    harness.workspace.add_clone(
        "/home/me/dev/app",
        &[("upstream", "https://github.com/octo/app")],
    );
    harness.workspace.set_remote_head(
        "/home/me/dev/app",
        "upstream",
        "feature-7",
        "0000000000000000000000000000000000000007",
    );
    harness.settle(Event::Key(Key::Char('c')));
    harness
}

/// #13: a fork whose target is its Upstream, its sheet open on PR 7.
fn upstream_sheet_open((cols, rows): (u16, u16)) -> Harness {
    let config = Config {
        owners: vec!["octo".to_owned()],
        main_clone_root: Some(PathBuf::from("/home/me/dev")),
        main_clones: BTreeMap::new(),
        linear: Vec::new(),
        skips: den::domain::Skips::default(),
        screenshot_repos: Vec::new(),
        merge_methods: den::domain::MergeMethods::default(),
        refresh_interval_secs: None,
        legacy_marker_prefixes: Vec::new(),
    };
    let upstreams = std::sync::Arc::new(support::fakes::FakeUpstreams::holding(
        den::domain::UpstreamTargets::new([support::build::repo_id("octo/app")]),
    ));
    let mut harness =
        Harness::with_stores(Ok(config), support::fakes::FakeCache::default(), upstreams);
    harness.send(Event::Resized { cols, rows });
    harness.answer(Ok(ObservationBuilder::new()
        .owner("octo")
        .fork("octo/app", Some("up/app"))
        // An Issue, not a PR: since decision b a PR's sheet starts on the
        // PR's own Repo whatever the fork's setting; an Issue's follows it.
        .issue(issue("octo/app", 9).assignee(ME))
        .build()));
    harness.start();
    harness.settle(Event::Key(Key::Char('c')));
    harness
}

fn dump(name: &str, harness: &Harness, (cols, rows): (u16, u16), color: ColorProfile, glyphs: GlyphProfile) {
    let theme = Theme::new(TerminalProfile::new(color, glyphs)).expect("theme");
    let buffer = frame::render(&theme, &harness.view, cols, rows).expect("renders");
    let mut cells = Vec::new();
    for y in 0..rows {
        for x in 0..cols {
            let c = &buffer[(x, y)];
            cells.push(serde_json::json!([c.symbol(), format!("{:?}", c.fg), format!("{:?}", c.bg), format!("{:?}", c.modifier)]));
        }
    }
    let doc = serde_json::json!({"cols": cols, "rows": rows, "color": format!("{color:?}"), "glyphs": format!("{glyphs:?}"), "cells": cells});
    std::fs::write(format!("/tmp/den-critique/{name}.json"), doc.to_string()).expect("write");
    std::fs::write(format!("/tmp/den-critique/{name}.txt"), frame::buffer_text(&buffer)).expect("write");
}

#[test]
#[ignore = "critique scratch dump"]
fn zz_dump_launch_sheets() {
    for (size, color, glyphs, tag) in [
        ((160, 45), ColorProfile::TrueColor, GlyphProfile::Unicode, "160x45-truecolor"),
        ((200, 56), ColorProfile::TrueColor, GlyphProfile::Unicode, "200x56-truecolor"),
        ((80, 24), ColorProfile::Mono, GlyphProfile::Ascii, "80x24-mono-ascii"),
    ] {
        dump(&format!("pr7-review-{tag}"), &sheet_open(size), size, color, glyphs);
        dump(&format!("issue9-upstream-{tag}"), &upstream_sheet_open(size), size, color, glyphs);
    }
}
