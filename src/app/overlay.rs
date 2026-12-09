//! Sheets over the screen, and the layout they depend on (#10): on a terminal too
//! narrow for the detail pane, `Enter` opens the detail as a sheet and `Esc` (or
//! `Enter` again) closes it.

use super::{
    App, Effect, Focus, Key, OverlayState,
    view_model::{PaletteItem, PaletteView},
};
use crate::layout::{Layout, TerminalSize};

/// State of the command palette overlay (`:` or `?`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PaletteState {
    pub query: String,
    pub selected: usize,
    /// Whether the palette opened from the sidebar, where sidebar-cursor
    /// commands (`ToggleUpstream`) have a visible target.
    pub sidebar_focus: bool,
}

/// Commands offered by the command palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    Refresh,
    LaunchJob,
    Filter,
    CopyReviewMarkers,
    ToggleUpstream,
    FocusLiveJob,
    Quit,
}

/// One static command entry in the palette registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteEntry {
    pub command: PaletteCommand,
    pub label: &'static str,
    pub shortcut: &'static str,
}

pub const PALETTE_COMMANDS: &[PaletteEntry] = &[
    PaletteEntry {
        command: PaletteCommand::Refresh,
        label: "Refresh",
        shortcut: "r",
    },
    PaletteEntry {
        command: PaletteCommand::LaunchJob,
        label: "Launch Job",
        shortcut: "c",
    },
    PaletteEntry {
        command: PaletteCommand::Filter,
        label: "Filter",
        shortcut: "/",
    },
    PaletteEntry {
        command: PaletteCommand::CopyReviewMarkers,
        label: "Copy review markers",
        shortcut: "m",
    },
    PaletteEntry {
        command: PaletteCommand::ToggleUpstream,
        label: "Toggle upstream",
        shortcut: "u",
    },
    PaletteEntry {
        command: PaletteCommand::FocusLiveJob,
        label: "Focus live Job",
        shortcut: "f",
    },
    PaletteEntry {
        command: PaletteCommand::Quit,
        label: "Quit",
        shortcut: "q",
    },
];

pub(super) fn filtered_commands(query: &str, sidebar_focus: bool) -> Vec<&'static PaletteEntry> {
    let q = query.trim();
    PALETTE_COMMANDS
        .iter()
        .filter(|entry| sidebar_focus || entry.command != PaletteCommand::ToggleUpstream)
        .filter(|entry| {
            if q.is_empty() {
                return true;
            }
            let hay = format!("{} [{}]", entry.label, entry.shortcut).to_lowercase();
            q.split_whitespace()
                .all(|tok| hay.contains(&tok.to_lowercase()))
        })
        .collect()
}

pub(super) fn build_palette_view(state: &PaletteState) -> PaletteView {
    let items: Vec<PaletteItem> = filtered_commands(&state.query, state.sidebar_focus)
        .into_iter()
        .map(|entry| PaletteItem {
            label: entry.label.to_owned(),
            shortcut: entry.shortcut.to_owned(),
        })
        .collect();
    let selected = if items.is_empty() {
        0
    } else {
        state.selected.min(items.len() - 1)
    };
    PaletteView {
        query: state.query.clone(),
        items,
        selected,
    }
}

impl App {
    /// Handles `key` if an overlay claims it; `None` lets the normal keys run.
    /// Keys an open sheet does not claim (`↑`/`↓`, `q`) still work under it:
    /// the detail sheet follows the selection.
    pub(super) fn overlay_key(&mut self, key: Key) -> Option<Vec<Effect>> {
        match (&self.overlay, key) {
            (Some(OverlayState::DetailSheet), Key::Esc | Key::Enter) => {
                self.overlay = None;
                Some(Vec::new())
            }
            (None, Key::Enter) if self.detail_needs_sheet() => {
                self.overlay = Some(OverlayState::DetailSheet);
                Some(Vec::new())
            }
            _ => None,
        }
    }

    pub(super) fn resized(&mut self, size: TerminalSize) -> Vec<Effect> {
        self.size = size;
        self.detail_page = 0;
        // Wide enough again: the detail pane shows what the sheet showed.
        if matches!(self.overlay, Some(OverlayState::DetailSheet))
            && Layout::for_size(size).has_detail_pane()
        {
            self.overlay = None;
        }
        if let Some(OverlayState::Launch(sheet)) = self.overlay.as_mut() {
            let view = super::view::launch::build(sheet);
            let (max_prompt, max_command) = crate::ui::launch::scroll_bounds(&view, size);
            sheet.prompt_scroll = sheet.prompt_scroll.min(max_prompt);
            sheet.command_scroll = sheet.command_scroll.min(max_command);
        }
        Vec::new()
    }

    /// The terminal has no room for the detail pane and something is selected.
    fn detail_needs_sheet(&self) -> bool {
        !Layout::for_size(self.size).has_detail_pane() && self.selected_index().is_some()
    }

    pub(super) fn open_palette(&mut self) {
        self.overlay = Some(OverlayState::Palette(PaletteState {
            sidebar_focus: self.scope.focus == Focus::Sidebar,
            ..PaletteState::default()
        }));
    }

    pub(super) fn palette_key(&mut self, mut palette: PaletteState, key: Key) -> Vec<Effect> {
        match key {
            Key::Interrupt => return vec![Effect::Quit],
            Key::Esc => return Vec::new(),
            Key::Up => {
                palette.selected = palette.selected.saturating_sub(1);
            }
            Key::Down => {
                let count = filtered_commands(&palette.query, palette.sidebar_focus).len();
                if let Some(last) = count.checked_sub(1) {
                    palette.selected = (palette.selected + 1).min(last);
                }
            }
            Key::Backspace => {
                palette.query.pop();
                palette.selected = 0;
            }
            Key::Char(c) if !c.is_control() => {
                palette.query.push(c);
                palette.selected = 0;
            }
            Key::Enter => {
                let filtered = filtered_commands(&palette.query, palette.sidebar_focus);
                if let Some(entry) = filtered.get(palette.selected) {
                    return self.run_palette_command(entry.command);
                }
            }
            _ => {}
        }
        self.overlay = Some(OverlayState::Palette(palette));
        Vec::new()
    }

    fn run_palette_command(&mut self, command: PaletteCommand) -> Vec<Effect> {
        match command {
            PaletteCommand::Refresh => self.refresh(),
            PaletteCommand::LaunchJob => self.open_launch_sheet(),
            PaletteCommand::Filter => {
                self.scope.focus = Focus::Filter;
                Vec::new()
            }
            PaletteCommand::CopyReviewMarkers => self.copy_markers(),
            PaletteCommand::ToggleUpstream => {
                // `toggle_upstream` reads the sidebar cursor (`app/upstream.rs`);
                // mirror the direct `u` guard (`app/mod.rs`) so invoking from
                // the list never mutates a fork left under the sidebar cursor.
                if self.scope.focus == Focus::Sidebar {
                    self.toggle_upstream()
                } else {
                    Vec::new()
                }
            }
            PaletteCommand::FocusLiveJob => self.focus_live_job(),
            PaletteCommand::Quit => vec![Effect::Quit],
        }
    }
}
