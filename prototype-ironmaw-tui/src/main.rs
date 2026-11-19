//! PROTOTYPE: throwaway, not den.
//! Plan: three IRONMAW Oxide variants of den's main screen (sidebar + Next Step list +
//! detail, as decided in the grill), switchable with ←/→ and a bottom switcher bar,
//! rendered through vendored raudbjorn-tui. A second axis (`b`) switches how the bear
//! is drawn: detected graphics protocol (kitty) / half-blocks / text mark.

mod bear;
mod data;
mod palette;

use bear::{BearArt, Renderer, SOURCES};
use crepuscularity_tui::TemplateContext;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use data::{STEPS, UiState};
use ratatui::{
    Frame, Terminal,
    backend::TestBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use ratatui_image::picker::Picker;
use raudbjorn_tui::{
    component::{ComponentRenderer, TemplateFile, TemplateRef, TemplateStore},
    profile::TerminalProfile,
};
use std::{sync::Arc, time::Duration};

const DEN_TEMPLATES: &str = include_str!("../templates/den.crepus");
const POLL: Duration = Duration::from_millis(100);
const SWITCHER_ROWS: u16 = 1;
const FOOTER_ROWS: u16 = 1;
const SHEET_MAX_WIDTH: u16 = 86;
const SHEET_HEIGHT: u16 = 17;
const WIDE_LAYOUT_MIN_COLS: u16 = 110;
const EMPTY_BEAR_MAX_ROWS: u16 = 12;
const SPLASH_BEAR_MAX_ROWS: u16 = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    A,
    B,
    C,
}

impl Variant {
    const ALL: [Self; 3] = [Self::A, Self::B, Self::C];
    fn key(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::A => "Machined: hairline boxes, one chamfer",
            Self::B => "Tonal plates: no boxes, sutures",
            Self::C => "Ledger: grouped table, drawer",
        }
    }
    fn step(self, delta: isize) -> Self {
        let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0) as isize;
        Self::ALL[(i + delta).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

struct App {
    variant: Variant,
    renderer: Renderer,
    source: usize,
    sheet: bool,
    detail_sheet: bool,
    splash: bool,
    ui: UiState,
}

struct Regions {
    header: Rect,
    bear: Rect,
    header_on_mark: bool,
    sidebar: Rect,
    list: Rect,
    detail: Rect,
    footer: Rect,
    v_sutures: Vec<Rect>,
    h_suture: Option<Rect>,
    chamfer: Option<(u16, u16, &'static str)>,
}

const NARROW_RAIL_COLS: u16 = 22;
const RAIL_SHARE_PERCENT: u16 = 22;
const RAIL_MIN_COLS: u16 = 30;
const RAIL_MAX_COLS: u16 = 40;
const DETAIL_SHEET_WIDTH: u16 = 60;

/// Rail scales with the window so repo names and tracked owner labels fit.
fn rail_cols(width: u16) -> u16 {
    (width * RAIL_SHARE_PERCENT / 100).clamp(RAIL_MIN_COLS, RAIL_MAX_COLS)
}

fn regions(v: Variant, app_area: Rect) -> Regions {
    let [main, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(FOOTER_ROWS)])
        .areas(app_area);
    let wide = main.width >= WIDE_LAYOUT_MIN_COLS;
    match v {
        Variant::A => {
            let [header, body] =
                Layout::vertical([Constraint::Length(4), Constraint::Fill(1)]).areas(main);
            let side_w = if wide { 26 } else { 22 };
            let (sidebar, list, detail) = if wide {
                let [s, l, d] = Layout::horizontal([
                    Constraint::Length(side_w),
                    Constraint::Fill(1),
                    Constraint::Length(38),
                ])
                .areas(body);
                (s, l, d)
            } else {
                let [s, rest] =
                    Layout::horizontal([Constraint::Length(side_w), Constraint::Fill(1)]).areas(body);
                let [l, d] =
                    Layout::vertical([Constraint::Fill(1), Constraint::Length(9)]).areas(rest);
                (s, l, d)
            };
            Regions {
                header,
                bear: Rect::new(header.x + 1, header.y, 10, 3),
                header_on_mark: false,
                sidebar,
                list,
                detail,
                footer,
                v_sutures: vec![],
                h_suture: None,
                chamfer: Some((detail.right() - 1, detail.y, "╲")),
            }
        }
        Variant::B => {
            let [header, body] =
                Layout::vertical([Constraint::Length(4), Constraint::Fill(1)]).areas(main);
            let (sidebar, s1, list, s2, detail, h_suture) = if wide {
                let [s, a, l, b, d] = Layout::horizontal([
                    Constraint::Length(rail_cols(main.width)),
                    Constraint::Length(1),
                    Constraint::Fill(1),
                    Constraint::Length(1),
                    Constraint::Length(40),
                ])
                .areas(body);
                (s, a, l, Some(b), d, None)
            } else {
                // Below WIDE_LAYOUT_MIN_COLS the detail pane is hidden; Enter opens it as a sheet.
                let [s, a, l] = Layout::horizontal([
                    Constraint::Length(NARROW_RAIL_COLS),
                    Constraint::Length(1),
                    Constraint::Fill(1),
                ])
                .areas(body);
                (s, a, l, None, Rect::default(), None)
            };
            Regions {
                header,
                bear: Rect::new(header.x + 1, header.y, 12, 4),
                header_on_mark: true,
                sidebar,
                list,
                detail,
                footer,
                v_sutures: [Some(s1), s2].into_iter().flatten().collect(),
                h_suture,
                chamfer: (!detail.is_empty()).then_some((detail.x, detail.y, "◢")),
            }
        }
        Variant::C => {
            let [header, body] =
                // 4-row header so the main bear is big enough to read.
                Layout::vertical([Constraint::Length(4), Constraint::Fill(1)]).areas(main);
            let [rail, s1, right] = Layout::horizontal([
                // Rail scales with the window so names and tracked owner labels fit.
                Constraint::Length(if wide { rail_cols(main.width) } else { NARROW_RAIL_COLS }),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(body);
            let [list, hs, detail] = Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Length(7),
            ])
            .areas(right);
            Regions {
                header,
                bear: Rect::new(header.x + 1, header.y, 13, 4),
                header_on_mark: true,
                sidebar: rail,
                list,
                detail,
                footer,
                v_sutures: vec![s1],
                h_suture: Some(hs),
                chamfer: Some((detail.x, detail.y, "◢")),
            }
        }
    }
}

fn section(v: Variant, part: &str) -> &'static str {
    let name = match (v, part) {
        (Variant::A, "header") => "A_Header",
        (Variant::A, "sidebar") => "A_Sidebar",
        (Variant::A, "list") => "A_List",
        (Variant::A, _) => "A_Detail",
        (Variant::B, "header") => "B_Header",
        (Variant::B, "sidebar") => "B_Sidebar",
        (Variant::B, "list") => "B_List",
        (Variant::B, _) => "B_Detail",
        (Variant::C, "header") => "C_Header",
        (Variant::C, "sidebar") => "C_Rail",
        (Variant::C, "list") => "C_Table",
        (Variant::C, _) => "C_Drawer",
    };
    name
}

struct Kit {
    renderer: ComponentRenderer,
    oxide: palette::Oxide,
    profile: TerminalProfile,
}

impl Kit {
    fn draw(&self, f: &mut Frame, name: &'static str, ctx: &TemplateContext, area: Rect) {
        // den's templates ride in the `Views` slot via a virtual-file override:
        // raudbjorn-tui's TemplateFile enum is closed (a finding for ADR-0001).
        let tref = TemplateRef {
            file: TemplateFile::Views,
            section: name,
        };
        if let Err(e) = self
            .renderer
            .render(tref, ctx, self.oxide.palette, self.profile, f, area)
        {
            let msg = Paragraph::new(format!("render {name}: {e}"))
                .style(Style::default().fg(Color::Red));
            f.render_widget(msg, area);
        }
    }
}

fn center_fit(area: Rect, aspect_wh: f32, max_rows: u16, font: (u16, u16)) -> Rect {
    let rows = area.height.min(max_rows);
    let cell_aspect = font.1 as f32 / font.0.max(1) as f32;
    let cols = ((rows as f32 * cell_aspect * aspect_wh).round() as u16).min(area.width);
    Rect::new(
        area.x + (area.width - cols) / 2,
        area.y + (area.height - rows) / 2,
        cols,
        rows,
    )
}

fn source_aspect(source: usize) -> f32 {
    match source {
        0 => 1448.0 / 1086.0,
        _ => 1.0,
    }
}

fn draw_bear(
    f: &mut Frame,
    art: &mut BearArt,
    app: &App,
    slot: &'static str,
    area: Rect,
    bg: (u8, u8, u8),
    roles: &palette::DenRoles,
) {
    match art.draw(f, slot, area, app.renderer, app.source, bg) {
        Ok(true) => {}
        Ok(false) => {
            let mark = Paragraph::new(Line::from(vec![
                Span::styled("▌", Style::default().fg(roles.action_hover)),
                Span::styled("den", Style::default().add_modifier(Modifier::BOLD)),
            ]));
            f.render_widget(mark, area);
        }
        Err(e) => f.render_widget(Paragraph::new(format!("bear: {e}")), area),
    }
}

fn render(f: &mut Frame, kit: &Kit, art: &mut BearArt, app: &App, font: (u16, u16)) {
    let full = f.area();
    let [app_area, switcher] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(SWITCHER_ROWS)]).areas(full);
    let roles = kit.oxide.roles;
    let pal = kit.oxide.palette;
    let r = regions(app.variant, app_area);
    // den must window its list itself: crepus squeezes overflowing rows to zero height.
    let capacity = match app.variant {
        Variant::A => r.list.height.saturating_sub(2),
        Variant::B => r.list.height.saturating_sub(3) / 2,
        Variant::C => r.list.height.saturating_sub(2 + 3),
    } as usize;
    let ctx = data::context(&app.ui, DEN_TEMPLATES, capacity.max(1));

    if app.splash {
        kit.draw(f, "Splash", &ctx, app_area);
        palette::paint_den_roles(f.buffer_mut(), roles);
        let above = Rect { height: app_area.height.saturating_sub(5), ..app_area };
        let r = center_fit(above, source_aspect(app.source), SPLASH_BEAR_MAX_ROWS, font);
        draw_bear(f, art, app, "splash", r, kit.oxide.mark_bg_rgb, &roles);
        draw_switcher(f, switcher, app, art);
        return;
    }

    kit.draw(f, section(app.variant, "header"), &ctx, r.header);
    kit.draw(f, section(app.variant, "sidebar"), &ctx, r.sidebar);
    if app.ui.empty {
        kit.draw(f, "EmptyState", &ctx, r.list);
    } else {
        kit.draw(f, section(app.variant, "list"), &ctx, r.list);
    }
    kit.draw(f, section(app.variant, "detail"), &ctx, r.detail);
    kit.draw(f, "Footer", &ctx, r.footer);

    // Sutures: where two regions actually join (IRONMAW), drawn in slate.
    let suture = Style::default().fg(pal.info).bg(pal.bg);
    for s in &r.v_sutures {
        for y in s.top()..s.bottom() {
            f.buffer_mut().set_string(s.x, y, "┊", suture);
        }
    }
    if let Some(h) = r.h_suture {
        f.buffer_mut()
            .set_string(h.x, h.y, "┄".repeat(h.width as usize), suture);
    }

    // The single chamfered corner (before the sheet, which may cover it).
    if let Some((x, y, glyph)) = r.chamfer {
        let style = if glyph == "╲" {
            Style::default().fg(roles.border_strong).bg(pal.surface_1)
        } else {
            Style::default().fg(pal.surface_2).bg(pal.bg)
        };
        f.buffer_mut().set_string(x, y, glyph, style);
    }

    let sheet_area = app.sheet.then(|| {
        let w = SHEET_MAX_WIDTH.min(app_area.width.saturating_sub(4));
        let h = SHEET_HEIGHT.min(app_area.height.saturating_sub(2));
        Rect::new(
            app_area.x + (app_area.width - w) / 2,
            app_area.y + (app_area.height - h) / 2,
            w,
            h,
        )
    });
    let detail_sheet_area = (app.detail_sheet && r.detail.is_empty() && !app.sheet).then(|| {
        let w = DETAIL_SHEET_WIDTH.min(app_area.width.saturating_sub(4));
        let h = app_area.height.saturating_sub(4);
        Rect::new(app_area.right() - w - 1, app_area.y + 2, w, h)
    });
    if let Some(da) = detail_sheet_area {
        f.render_widget(Clear, da);
        kit.draw(f, section(app.variant, "detail"), &ctx, da);
        f.buffer_mut().set_string(da.x, da.y, "◢", Style::default().fg(pal.surface_2).bg(pal.bg));
    }
    let sheet_area = sheet_area.or(detail_sheet_area);
    if let Some(sa) = sheet_area.filter(|_| app.sheet) {
        f.render_widget(Clear, sa);
        kit.draw(f, "LaunchSheet", &ctx, sa);
    }
    palette::paint_den_roles(f.buffer_mut(), roles);

    // Bears last, so nothing overdraws the image cells.
    let header_bg = if r.header_on_mark { kit.oxide.mark_bg_rgb } else { kit.oxide.bg_rgb };
    let hb = center_fit(r.bear, source_aspect(app.source), r.bear.height, font);
    let hb = Rect { x: r.bear.x, ..hb };
    let covered = |b: Rect| sheet_area.is_some_and(|s| s.intersects(b));
    if !covered(hb) {
        draw_bear(f, art, app, "header", hb, header_bg, &roles);
    }
    if app.ui.empty {
        let above = Rect { height: r.list.height.saturating_sub(4), ..r.list };
        let eb = center_fit(above, source_aspect(app.source), EMPTY_BEAR_MAX_ROWS, font);
        if !covered(eb) {
            draw_bear(f, art, app, "hero", eb, kit.oxide.bg_rgb, &roles);
        }
    }
    draw_switcher(f, switcher, app, art);
}

/// Deliberately NOT IRONMAW: a white pill so it can't be mistaken for the design.
fn draw_switcher(f: &mut Frame, area: Rect, app: &App, art: &BearArt) {
    let pill = Style::default().fg(Color::Black).bg(Color::White);
    let key = pill.add_modifier(Modifier::BOLD);
    let renderer = match app.renderer {
        Renderer::Detected => art.detected_name.as_str(),
        Renderer::Halfblocks => "halfblocks",
        Renderer::TextMark => "text mark",
    };
    let line = Line::from(vec![
        Span::styled(" ◀ ", key),
        Span::styled(format!("{} · {}", app.variant.key(), app.variant.name()), pill),
        Span::styled(" ▶ ", key),
        Span::styled(" │ ", pill),
        Span::styled("b", key),
        Span::styled(format!(" bear: {renderer} "), pill),
        Span::styled("m", key),
        Span::styled(format!(" art: {} ", SOURCES[app.source].0), pill),
        Span::styled("│ ", pill),
        Span::styled("s", key),
        Span::styled(" sheet ", pill),
        Span::styled("e", key),
        Span::styled(" empty ", pill),
        Span::styled("p", key),
        Span::styled(" splash ", pill),
    ]);
    f.render_widget(Paragraph::new(line).style(pill), area);
}

fn handle_key(app: &mut App, code: KeyCode) -> bool {
    if app.splash {
        app.splash = false;
        return true;
    }
    match code {
        KeyCode::Char('q') => return false,
        KeyCode::Esc if app.sheet => app.sheet = false,
        KeyCode::Esc if app.detail_sheet => app.detail_sheet = false,
        KeyCode::Esc => return false,
        KeyCode::Left | KeyCode::Char('h') => app.variant = app.variant.step(-1),
        KeyCode::Right | KeyCode::Char('l') => app.variant = app.variant.step(1),
        KeyCode::Down | KeyCode::Char('j') => {
            app.ui.selected = (app.ui.selected + 1).min(STEPS.len() - 1);
            app.ui.upstream = false;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.ui.selected = app.ui.selected.saturating_sub(1);
            app.ui.upstream = false;
        }
        KeyCode::Char('b') => app.renderer = app.renderer.next(),
        KeyCode::Char('m') => app.source = (app.source + 1) % SOURCES.len(),
        KeyCode::Char('e') => app.ui.empty = !app.ui.empty,
        KeyCode::Char('p') => app.splash = true,
        KeyCode::Char('c') | KeyCode::Char('s') => {
            if STEPS[app.ui.selected].archived {
                app.ui.status = "archived · no Job".into();
            } else {
                app.sheet = !app.sheet;
            }
        }
        KeyCode::Char('u') => {
            if STEPS[app.ui.selected].fork_upstream.is_some() {
                app.ui.upstream = !app.ui.upstream;
            } else {
                app.ui.status = "not a fork · target is fixed".into();
            }
        }
        KeyCode::Enter if app.sheet => {
            app.sheet = false;
            app.ui.status = "PROTOTYPE · would run kitty @ launch --type=os-window claude …".into();
        }
        KeyCode::Enter => app.detail_sheet = !app.detail_sheet,
        _ => {}
    }
    true
}

fn new_app(variant: Variant) -> App {
    App {
        variant,
        renderer: Renderer::Detected,
        source: 0,
        sheet: false,
        detail_sheet: false,
        splash: false,
        ui: UiState {
            selected: 0,
            sidebar_selected: 0,
            upstream: false,
            empty: false,
            status: String::new(),
        },
    }
}

fn kit() -> Result<Kit, String> {
    if let Err(e) = crepuscularity_tui::parse_component_file(DEN_TEMPLATES) {
        return Err(format!("templates/den.crepus: {e}"));
    }
    let store = TemplateStore::load_embedded().map_err(|e| format!("{e:?}"))?;
    Ok(Kit {
        renderer: ComponentRenderer::new(Arc::new(store)),
        oxide: palette::load()?,
        profile: TerminalProfile::from_env().map_err(|e| e.to_string())?,
    })
}

/// `--dump A --width 120 --height 30 [--sheet] [--empty] [--splash] [--select N] [--upstream]`
fn dump(args: &[String]) -> Result<(), String> {
    let get = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let variant = match get("--dump").as_deref() {
        Some("B") => Variant::B,
        Some("C") => Variant::C,
        _ => Variant::A,
    };
    let width: u16 = get("--width").and_then(|v| v.parse().ok()).unwrap_or(120);
    let height: u16 = get("--height").and_then(|v| v.parse().ok()).unwrap_or(30);
    let mut app = new_app(variant);
    app.sheet = has("--sheet");
    app.detail_sheet = has("--detail");
    app.ui.empty = has("--empty");
    app.splash = has("--splash");
    app.ui.upstream = has("--upstream");
    app.renderer = if has("--textmark") { Renderer::TextMark } else { Renderer::Halfblocks };
    app.ui.selected = get("--select").and_then(|v| v.parse().ok()).unwrap_or(0);
    let kit = kit()?;
    let picker = Picker::halfblocks();
    let font = (picker.font_size().width, picker.font_size().height);
    let mut art = BearArt::new(picker);
    let mut term = Terminal::new(TestBackend::new(width, height)).map_err(|e| e.to_string())?;
    term.draw(|f| render(f, &kit, &mut art, &app, font))
        .map_err(|e| e.to_string())?;
    let buf = term.backend().buffer();
    for y in 0..height {
        let row: String = (0..width)
            .map(|x| buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "))
            .collect();
        println!("{}", row.trim_end());
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let kit = kit()?;
    let mut terminal = ratatui::init();
    // Must happen before any event read: the query reply arrives on stdin.
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let font = (picker.font_size().width, picker.font_size().height);
    let mut art = BearArt::new(picker);
    let mut app = new_app(Variant::A);
    app.splash = true;
    let result = loop {
        if let Err(e) = terminal.draw(|f| render(f, &kit, &mut art, &app, font)) {
            break Err(e.to_string());
        }
        match event::poll(POLL) {
            Ok(true) => match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                    if !handle_key(&mut app, k.code) {
                        break Ok(());
                    }
                }
                Ok(_) => {}
                Err(e) => break Err(e.to_string()),
            },
            Ok(false) => {}
            Err(e) => break Err(e.to_string()),
        }
    };
    ratatui::restore();
    result
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let result = if args.iter().any(|a| a == "--dump") { dump(&args) } else { run() };
    if let Err(e) = result {
        eprintln!("den-prototype: {e}");
        std::process::exit(1);
    }
}
