//! IDE colors: built-in themes and the [ui.colors] overrides from the config

use std::collections::BTreeMap;
use std::sync::OnceLock;

use anyhow::{Result, bail};
use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Focus, the session on screen, headings
    pub accent: Color,
    /// Secondary text and lines
    pub dim: Color,
    /// Text on an accent background
    pub on_accent: Color,
    /// The cursor row in lists
    pub selection_bg: Color,
    pub selection_fg: Color,
    /// List rows in popups
    pub popup_bg: Color,
    pub working: Color,
    /// Waiting for input with no known reason
    pub waiting: Color,
    pub question: Color,
    /// Permission prompts and plans
    pub attention: Color,
    pub ok: Color,
    pub error: Color,
    /// A session that is marked done
    pub done: Color,
    /// Project names in the sidebar
    pub project: Color,
    /// Key hints and buttons
    pub key: Color,
    /// Footer messages and the search prompt
    pub message: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[allow(clippy::too_many_arguments)]
const fn theme(
    accent: u32,
    dim: u32,
    on_accent: u32,
    selection_bg: u32,
    selection_fg: u32,
    popup_bg: u32,
    working: u32,
    waiting: u32,
    question: u32,
    attention: u32,
    ok: u32,
    error: u32,
    project: u32,
    key: u32,
    message: u32,
    done: u32,
) -> Theme {
    Theme {
        accent: rgb(accent),
        dim: rgb(dim),
        on_accent: rgb(on_accent),
        selection_bg: rgb(selection_bg),
        selection_fg: rgb(selection_fg),
        popup_bg: rgb(popup_bg),
        working: rgb(working),
        waiting: rgb(waiting),
        question: rgb(question),
        attention: rgb(attention),
        ok: rgb(ok),
        error: rgb(error),
        project: rgb(project),
        key: rgb(key),
        message: rgb(message),
        done: rgb(done),
    }
}

/// The colors of your terminal palette, so the IDE follows the terminal theme
pub const TERMINAL: Theme = Theme {
    accent: Color::Indexed(5),
    dim: Color::Indexed(8),
    on_accent: Color::Indexed(0),
    selection_bg: Color::Indexed(8),
    selection_fg: Color::Indexed(15),
    popup_bg: Color::Indexed(0),
    working: Color::Indexed(6),
    waiting: Color::Indexed(3),
    question: Color::Indexed(4),
    // The 16-color palette has no orange
    attention: Color::Indexed(208),
    ok: Color::Indexed(2),
    error: Color::Indexed(1),
    project: Color::Indexed(6),
    key: Color::Indexed(3),
    message: Color::Indexed(5),
    done: Color::Indexed(12),
};

pub const THEMES: &[(&str, Theme)] = &[
    ("terminal", TERMINAL),
    (
        "catppuccin-mocha",
        theme(
            0xcba6f7, 0x6c7086, 0x11111b, 0x45475a, 0xcdd6f4, 0x181825, 0x89dceb, 0xf9e2af, 0x89b4fa, 0xfab387,
            0xa6e3a1, 0xf38ba8, 0x74c7ec, 0xf9e2af, 0xf5e0dc, 0xb4befe,
        ),
    ),
    (
        "catppuccin-latte",
        theme(
            0x8839ef, 0x9ca0b0, 0xeff1f5, 0xbcc0cc, 0x4c4f69, 0xe6e9ef, 0x04a5e5, 0xdf8e1d, 0x1e66f5, 0xfe640b,
            0x40a02b, 0xd20f39, 0x209fb5, 0xdf8e1d, 0xdc8a78, 0x7287fd,
        ),
    ),
    (
        "gruvbox-dark",
        theme(
            0xd3869b, 0x928374, 0x282828, 0x504945, 0xebdbb2, 0x32302f, 0x8ec07c, 0xfabd2f, 0x83a598, 0xfe8019,
            0xb8bb26, 0xfb4934, 0x8ec07c, 0xfabd2f, 0xfe8019, 0x458588,
        ),
    ),
    (
        "tokyo-night",
        theme(
            0xbb9af7, 0x565f89, 0x1a1b26, 0x33467c, 0xc0caf5, 0x16161e, 0x7dcfff, 0xe0af68, 0x7aa2f7, 0xff9e64,
            0x9ece6a, 0xf7768e, 0x7dcfff, 0xe0af68, 0x73daca, 0x2ac3de,
        ),
    ),
    (
        "nord",
        theme(
            0x88c0d0, 0x4c566a, 0x2e3440, 0x434c5e, 0xeceff4, 0x3b4252, 0x8fbcbb, 0xebcb8b, 0x81a1c1, 0xd08770,
            0xa3be8c, 0xbf616a, 0x81a1c1, 0xebcb8b, 0xb48ead, 0x5e81ac,
        ),
    ),
    (
        "dracula",
        theme(
            0xbd93f9, 0x6272a4, 0x282a36, 0x44475a, 0xf8f8f2, 0x21222c, 0x8be9fd, 0xf1fa8c, 0xff79c6, 0xffb86c,
            0x50fa7b, 0xff5555, 0x8be9fd, 0xf1fa8c, 0xff79c6, 0xcaa9fa,
        ),
    ),
    (
        "rose-pine",
        theme(
            0xc4a7e7, 0x6e6a86, 0x191724, 0x403d52, 0xe0def4, 0x1f1d2e, 0x9ccfd8, 0x908caa, 0x8fb4e0, 0xf6c177,
            0x5fa8a4, 0xeb6f92, 0xeb6f92, 0xc4a7e7, 0xebbcba, 0x31748f,
        ),
    ),
    (
        "solarized-dark",
        theme(
            0x6c71c4, 0x586e75, 0x002b36, 0x073642, 0x93a1a1, 0x073642, 0x2aa198, 0xb58900, 0x268bd2, 0xcb4b16,
            0x859900, 0xdc322f, 0x268bd2, 0xb58900, 0xd33682, 0x839496,
        ),
    ),
];

static CURRENT: OnceLock<Theme> = OnceLock::new();

/// The theme of this IDE; `terminal` until `init` runs
pub fn th() -> &'static Theme {
    CURRENT.get().unwrap_or(&TERMINAL)
}

pub fn init(name: &str, colors: &BTreeMap<String, String>) -> Result<()> {
    let _ = CURRENT.set(build(name, colors)?);
    Ok(())
}

pub fn build(name: &str, colors: &BTreeMap<String, String>) -> Result<Theme> {
    let Some((_, mut t)) = THEMES.iter().find(|(n, _)| *n == name).copied() else {
        let names: Vec<&str> = THEMES.iter().map(|(n, _)| *n).collect();
        bail!("unknown theme '{name}', the themes are: {}", names.join(", "));
    };
    for (key, value) in colors {
        let c = parse_color(value).map_err(|e| anyhow::anyhow!("[ui.colors] {key}: {e}"))?;
        let slot = match key.as_str() {
            "accent" => &mut t.accent,
            "dim" => &mut t.dim,
            "on_accent" => &mut t.on_accent,
            "selection_bg" => &mut t.selection_bg,
            "selection_fg" => &mut t.selection_fg,
            "popup_bg" => &mut t.popup_bg,
            "working" => &mut t.working,
            "waiting" => &mut t.waiting,
            "question" => &mut t.question,
            "attention" => &mut t.attention,
            "ok" => &mut t.ok,
            "error" => &mut t.error,
            "done" => &mut t.done,
            "project" => &mut t.project,
            "key" => &mut t.key,
            "message" => &mut t.message,
            _ => bail!("unknown color '{key}' in [ui.colors]"),
        };
        *slot = c;
    }
    Ok(t)
}

/// "#rrggbb", a palette number 0-255, a color name like "magenta" or "bright-blue", or "default"
pub fn parse_color(s: &str) -> Result<Color> {
    let s = s.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6
            && let Ok(v) = u32::from_str_radix(hex, 16)
        {
            return Ok(rgb(v));
        }
        bail!("'{s}' is not a #rrggbb color");
    }
    if let Ok(i) = s.parse::<u8>() {
        return Ok(Color::Indexed(i));
    }
    const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    let (bright, base) = match s.strip_prefix("bright-") {
        Some(b) => (true, b),
        None => (false, s.as_str()),
    };
    if let Some(i) = NAMES.iter().position(|n| *n == base) {
        return Ok(Color::Indexed(i as u8 + if bright { 8 } else { 0 }));
    }
    if s == "default" || s == "reset" {
        return Ok(Color::Reset);
    }
    bail!("'{s}' is not a color: use #rrggbb, a number 0-255, or a name like magenta")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#cba6f7").unwrap(), Color::Rgb(0xcb, 0xa6, 0xf7));
        assert_eq!(parse_color("208").unwrap(), Color::Indexed(208));
        assert_eq!(parse_color("Magenta").unwrap(), Color::Indexed(5));
        assert_eq!(parse_color("bright-blue").unwrap(), Color::Indexed(12));
        assert_eq!(parse_color("default").unwrap(), Color::Reset);
        assert!(parse_color("#12").is_err());
        assert!(parse_color("pink").is_err());
    }

    #[test]
    fn overrides() {
        let mut c = BTreeMap::new();
        c.insert("accent".into(), "#ff0000".into());
        let t = build("nord", &c).unwrap();
        assert_eq!(t.accent, Color::Rgb(255, 0, 0));
        assert_eq!(t.ok, rgb(0xa3be8c));
        c.insert("project".into(), "#00ff00".into());
        assert_eq!(build("nord", &c).unwrap().project, Color::Rgb(0, 255, 0));
        c.insert("nope".into(), "1".into());
        assert!(build("nord", &c).is_err());
        assert!(build("missing", &BTreeMap::new()).is_err());
        c.remove("nope");
        c.insert("done".into(), "#010203".into());
        assert_eq!(build("nord", &c).unwrap().done, Color::Rgb(1, 2, 3));
    }

    #[test]
    fn status_colors_differ() {
        for (name, t) in THEMES {
            let c = [t.working, t.waiting, t.question, t.attention, t.ok, t.error, t.done];
            for i in 0..c.len() {
                for j in i + 1..c.len() {
                    assert_ne!(c[i], c[j], "{name}: status colors {i} and {j} are equal");
                }
            }
        }
    }
}
