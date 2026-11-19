//! PROTOTYPE: IRONMAW Oxide palette, read from IRONMAW's resolved DTCG tokens
//! at compile time (never hand-typed hex, per the token-source-of-truth rule).

use ratatui::style::Color;
use raudbjorn_tui::theme::TerminalPalette;
use serde_json::Value;

const OXIDE_TOKENS: &str = include_str!(
    "../../../appearance/IRONMAW/src/lib/tokens/resolved/oxide.tokens.json"
);

/// Roles IRONMAW needs that raudbjorn-tui's `TerminalPalette` has no slot for.
/// Templates mark them with `#bb00NN` sentinels; `paint_den_roles` resolves them.
#[derive(Debug, Clone, Copy)]
pub struct DenRoles {
    pub selected: Color,
    pub mark_bg: Color,
    pub border_strong: Color,
    pub action_hover: Color,
}

pub struct Oxide {
    pub palette: TerminalPalette,
    pub roles: DenRoles,
    /// Used to pre-composite the bear so transparency never meets the terminal.
    pub bg_rgb: (u8, u8, u8),
    pub mark_bg_rgb: (u8, u8, u8),
}

fn hex(colors: &Value, key: &str) -> Result<(u8, u8, u8), String> {
    let raw = colors
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("oxide token color.{key} missing"))?;
    let h = raw.trim_start_matches('#');
    let byte = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16).map_err(|e| format!("color.{key}={raw}: {e}"))
    };
    if h.len() != 6 {
        return Err(format!("color.{key}={raw}: expected #RRGGBB"));
    }
    Ok((byte(0)?, byte(2)?, byte(4)?))
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::Rgb(r, g, b)
}

pub fn load() -> Result<Oxide, String> {
    let doc: Value = serde_json::from_str(OXIDE_TOKENS).map_err(|e| e.to_string())?;
    let c = doc.get("color").ok_or("oxide tokens have no `color` group")?;
    let col = |k: &str| hex(c, k).map(rgb);

    // Direct mappings, plus PROPOSED fills for the slots IRONMAW has no token for:
    //   accent_2  -> structure-text  (secondary, quiet)
    //   info      -> structure       (slate holds the structure together)
    //   syn_*     -> drawn from the brand roles; only matter if den shows code.
    let palette = TerminalPalette {
        bg: col("bg")?,
        surface_1: col("surface-1")?,
        surface_2: col("surface-2")?,
        surface_3: col("surface-3")?,
        border: col("border")?,
        text: col("text")?,
        text_strong: col("text-strong")?,
        text_muted: col("text-muted")?,
        text_faint: col("text-faint")?,
        accent: col("accent")?,
        accent_2: col("structure-text")?,
        accent_rust: col("action")?,
        mix_target: col("mix-target")?,
        success: col("success")?,
        error: col("error")?,
        warning: col("warning")?,
        info: col("structure")?,
        syn_keyword: col("accent")?,
        syn_string: col("success")?,
        syn_var: col("text")?,
        syn_func: col("structure-text")?,
        syn_comment: col("text-faint")?,
        syn_number: col("action-hover")?,
    };
    let roles = DenRoles {
        selected: col("selected")?,
        mark_bg: col("mark-bg")?,
        border_strong: col("border-strong")?,
        action_hover: col("action-hover")?,
    };
    Ok(Oxide {
        palette,
        roles,
        bg_rgb: hex(c, "bg")?,
        mark_bg_rgb: hex(c, "mark-bg")?,
    })
}

/// Second sentinel pass for den-only roles (`#bb00NN`).
pub fn paint_den_roles(buf: &mut ratatui::buffer::Buffer, roles: DenRoles) {
    let map = |c: Color| match c {
        Color::Rgb(0xbb, 0x00, 0x01) => roles.selected,
        Color::Rgb(0xbb, 0x00, 0x02) => roles.mark_bg,
        Color::Rgb(0xbb, 0x00, 0x03) => roles.border_strong,
        Color::Rgb(0xbb, 0x00, 0x04) => roles.action_hover,
        other => other,
    };
    for cell in buf.content.iter_mut() {
        cell.fg = map(cell.fg);
        cell.bg = map(cell.bg);
    }
}
