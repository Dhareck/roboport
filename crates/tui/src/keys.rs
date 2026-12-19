//! Key conversion, key specs like "ctrl+space" and the key map of the commands

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use crossterm::event::{KeyCode as CK, KeyEvent as CKE, KeyModifiers as CM};
use roboport_proto::{KeyCode, KeyEvent, mods};

use crate::commands::Command;

pub fn to_proto(k: &CKE) -> Option<KeyEvent> {
    let mut m = 0u8;
    if k.modifiers.contains(CM::SHIFT) {
        m |= mods::SHIFT;
    }
    if k.modifiers.contains(CM::ALT) {
        m |= mods::ALT;
    }
    if k.modifiers.contains(CM::CONTROL) {
        m |= mods::CTRL;
    }
    if k.modifiers.contains(CM::SUPER) {
        m |= mods::SUPER;
    }
    let code = match k.code {
        CK::Char(c) => KeyCode::Char(c),
        CK::Enter => KeyCode::Enter,
        CK::Tab => KeyCode::Tab,
        CK::BackTab => KeyCode::BackTab,
        CK::Backspace => KeyCode::Backspace,
        CK::Esc => KeyCode::Esc,
        CK::Left => KeyCode::Left,
        CK::Right => KeyCode::Right,
        CK::Up => KeyCode::Up,
        CK::Down => KeyCode::Down,
        CK::Home => KeyCode::Home,
        CK::End => KeyCode::End,
        CK::PageUp => KeyCode::PageUp,
        CK::PageDown => KeyCode::PageDown,
        CK::Insert => KeyCode::Insert,
        CK::Delete => KeyCode::Delete,
        CK::F(n) => KeyCode::F(n),
        _ => return None,
    };
    Some(KeyEvent::new(code, m))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    pub code: CK,
    pub mods: CM,
}

impl KeySpec {
    pub fn parse(spec: &str) -> Result<Self> {
        let mut mods = CM::NONE;
        let parts: Vec<&str> = spec.split('+').map(str::trim).collect();
        let (key, mod_parts) = parts.split_last().unwrap();
        for m in mod_parts {
            mods |= match m.to_ascii_lowercase().as_str() {
                "ctrl" | "c" => CM::CONTROL,
                "alt" | "a" | "meta" | "m" => CM::ALT,
                "shift" | "s" => CM::SHIFT,
                "super" => CM::SUPER,
                other => bail!("unknown modifier '{other}' in key '{spec}'"),
            };
        }
        let code = match key.to_ascii_lowercase().as_str() {
            "space" => CK::Char(' '),
            "enter" => CK::Enter,
            "tab" => CK::Tab,
            "esc" | "escape" => CK::Esc,
            "backspace" | "bs" => CK::Backspace,
            "up" => CK::Up,
            "down" => CK::Down,
            "left" => CK::Left,
            "right" => CK::Right,
            "home" => CK::Home,
            "end" => CK::End,
            "pgup" | "pageup" => CK::PageUp,
            "pgdn" | "pagedown" => CK::PageDown,
            "delete" | "del" => CK::Delete,
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => CK::F(f[1..].parse().unwrap()),
            _ if key.chars().count() == 1 => CK::Char(key.chars().next().unwrap()),
            other => bail!("unknown key '{other}' in key '{spec}'"),
        };
        Ok(Self::norm(code, mods))
    }

    /// `shift+h` is `H`, so a spec and a key event compare with `==`
    fn norm(code: CK, mods: CM) -> Self {
        // Some terminals send ctrl+space as NUL, which crossterm reports as ctrl+@ or ctrl+2
        let code = match code {
            CK::Char('@') | CK::Char('2') if mods.contains(CM::CONTROL) => CK::Char(' '),
            c => c,
        };
        match code {
            CK::Char(c) if c.is_ascii_lowercase() && mods.contains(CM::SHIFT) => {
                Self { code: CK::Char(c.to_ascii_uppercase()), mods: mods - CM::SHIFT }
            }
            CK::Char(_) => Self { code, mods: mods - CM::SHIFT },
            _ => Self { code, mods },
        }
    }

    /// Exact match for the key map: `H` and `h` are different keys
    pub fn is(&self, k: &CKE) -> bool {
        *self == Self::norm(k.code, k.modifiers)
    }

    pub fn matches(&self, k: &CKE) -> bool {
        let norm = |c: CK| match c {
            CK::Char(c) => CK::Char(c.to_ascii_lowercase()),
            c => c,
        };
        // Some terminals send ctrl+space as NUL, which crossterm reports as ctrl+@ or ctrl+2
        let code = match k.code {
            CK::Char('@') | CK::Char('2') if k.modifiers.contains(CM::CONTROL) => CK::Char(' '),
            c => c,
        };
        let km = k.modifiers - CM::SHIFT;
        norm(code) == norm(self.code) && km == self.mods - CM::SHIFT
    }

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.mods.contains(CM::CONTROL) {
            s.push_str("ctrl+");
        }
        if self.mods.contains(CM::ALT) {
            s.push_str("alt+");
        }
        if self.mods.contains(CM::SHIFT) {
            s.push_str("shift+");
        }
        match self.code {
            CK::Char(' ') => s.push_str("space"),
            CK::PageUp => s.push_str("pgup"),
            CK::PageDown => s.push_str("pgdn"),
            CK::Char(c) => s.push(c),
            other => s.push_str(&format!("{other:?}").to_lowercase()),
        }
        s
    }
}

/// Where a key binding works
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyContext {
    /// After the prefix key
    Prefix,
    /// Directly, with no prefix
    Global,
    /// While the sidebar has focus
    Sidebar,
}

/// The default bindings; `[keys]` in the config changes them
const DEFAULTS: &[(&str, Command)] = {
    use Command::*;
    &[
        ("prefix c", ThreadNew),
        ("prefix t", TabNew),
        ("prefix v", SplitRight),
        ("prefix %", SplitRight),
        ("prefix |", SplitRight),
        ("prefix s", SplitDown),
        ("prefix \"", SplitDown),
        ("prefix -", SplitDown),
        ("prefix x", PaneClose),
        ("prefix z", PaneZoom),
        ("prefix h", FocusLeft),
        ("prefix j", FocusDown),
        ("prefix k", FocusUp),
        ("prefix l", FocusRight),
        ("prefix H", ResizeLeft),
        ("prefix J", ResizeDown),
        ("prefix K", ResizeUp),
        ("prefix L", ResizeRight),
        ("prefix [", TabPrev),
        ("prefix ]", TabNext),
        ("prefix {", TabMoveLeft),
        ("prefix }", TabMoveRight),
        ("prefix 1", TabSelect(0)),
        ("prefix 2", TabSelect(1)),
        ("prefix 3", TabSelect(2)),
        ("prefix 4", TabSelect(3)),
        ("prefix 5", TabSelect(4)),
        ("prefix 6", TabSelect(5)),
        ("prefix 7", TabSelect(6)),
        ("prefix 8", TabSelect(7)),
        ("prefix 9", TabSelect(8)),
        ("prefix n", ThreadNext),
        ("prefix p", ThreadPrev),
        ("prefix f", ThreadFind),
        ("prefix w", ThreadFind),
        ("prefix r", ThreadRename),
        ("prefix X", ThreadKill),
        ("prefix D", ThreadDone),
        ("prefix G", DevvmReview),
        ("prefix g", DevvmFetch),
        ("prefix pgup", ScrollUp),
        ("prefix u", ScrollUp),
        ("prefix pgdn", ScrollDown),
        ("prefix /", Search),
        ("prefix b", SidebarToggle),
        ("prefix e", SidebarFocus),
        ("prefix :", PaletteOpen),
        ("prefix ?", Help),
        ("prefix q", Quit),
        ("prefix d", Quit),
        ("alt+h", FocusLeft),
        ("alt+j", FocusDown),
        ("alt+k", FocusUp),
        ("alt+l", FocusRight),
        ("alt+n", ThreadNext),
        ("alt+p", ThreadPrev),
        ("alt+1", TabSelect(0)),
        ("alt+2", TabSelect(1)),
        ("alt+3", TabSelect(2)),
        ("alt+4", TabSelect(3)),
        ("alt+5", TabSelect(4)),
        ("alt+6", TabSelect(5)),
        ("alt+7", TabSelect(6)),
        ("alt+8", TabSelect(7)),
        ("alt+9", TabSelect(8)),
        ("sidebar j", SidebarDown),
        ("sidebar down", SidebarDown),
        ("sidebar k", SidebarUp),
        ("sidebar up", SidebarUp),
        ("sidebar enter", SidebarOpen),
        ("sidebar o", SidebarOpen),
        ("sidebar O", SidebarOpen),
        ("sidebar space", SidebarFold),
        ("sidebar tab", SidebarFold),
        ("sidebar f", SidebarFold),
        ("sidebar F", SidebarFold),
        ("sidebar l", SidebarLeave),
        ("sidebar right", SidebarLeave),
        ("sidebar esc", SidebarLeave),
        ("sidebar c", ThreadNew),
        ("sidebar n", ThreadNew),
        ("sidebar /", ThreadFind),
        ("sidebar r", ThreadRename),
        ("sidebar R", ThreadRename),
        ("sidebar d", ThreadDone),
        ("sidebar D", ThreadDone),
        ("sidebar a", ThreadArchive),
        ("sidebar A", ThreadArchive),
        ("sidebar x", ThreadKill),
        ("sidebar X", ThreadKill),
    ]
};

/// Key bindings of all commands
#[derive(Clone, Debug)]
pub struct Keymap {
    binds: Vec<(KeyContext, KeySpec, Command)>,
}

/// A binding like "prefix v", "alt+h" or "sidebar j"
pub fn parse_binding(spec: &str) -> Result<(KeyContext, KeySpec)> {
    let spec = spec.trim();
    let (ctx, key) = match spec.split_once(' ') {
        Some(("prefix", k)) => (KeyContext::Prefix, k.trim()),
        Some(("sidebar", k)) => (KeyContext::Sidebar, k.trim()),
        Some((w, _)) => bail!("unknown key context '{w}' in key '{spec}'; use prefix, sidebar or no context"),
        None => (KeyContext::Global, spec),
    };
    if key.is_empty() {
        bail!("no key in '{spec}'");
    }
    Ok((ctx, KeySpec::parse(key)?))
}

impl Keymap {
    /// The defaults, changed by the `[keys]` table: key -> command id, or "none"
    pub fn new(overrides: &BTreeMap<String, String>) -> Result<Self> {
        let mut binds: Vec<_> = DEFAULTS
            .iter()
            .map(|(s, c)| {
                let (ctx, k) = parse_binding(s).expect("default key binding");
                (ctx, k, *c)
            })
            .collect();
        for (spec, id) in overrides {
            let (ctx, key) = parse_binding(spec).map_err(|e| anyhow::anyhow!("[keys]: {e}"))?;
            let cmd = match id.trim() {
                "none" => None,
                id => match Command::from_id(id) {
                    Some(c) => Some(c),
                    None => bail!("[keys]: unknown command '{id}' for key '{spec}'"),
                },
            };
            binds.retain(|(c, k, _)| !(*c == ctx && *k == key));
            if let Some(cmd) = cmd {
                binds.push((ctx, key, cmd));
            }
        }
        Ok(Self { binds })
    }

    pub fn lookup(&self, ctx: KeyContext, k: &CKE) -> Option<Command> {
        self.binds.iter().find(|(c, s, _)| *c == ctx && s.is(k)).map(|(_, _, cmd)| *cmd)
    }

    /// Key labels of a command in one context, in binding order
    pub fn keys_for(&self, ctx: KeyContext, cmd: Command) -> Vec<String> {
        self.binds.iter().filter(|(c, _, x)| *c == ctx && *x == cmd).map(|(_, k, _)| k.label()).collect()
    }

    /// Rows for the help and the which-key menu: (keys, label). A group of commands shares one row
    pub fn rows(&self, ctx: KeyContext, show: impl Fn(Command) -> bool) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut last_group = None;
        for &cmd in Command::ALL {
            let keys = self.keys_for(ctx, cmd);
            if keys.is_empty() || !show(cmd) {
                continue;
            }
            match cmd.group() {
                Some(g) if last_group == Some(g) => {
                    let row = rows.last_mut().expect("group has a row");
                    row.0.push('/');
                    row.0.push_str(&keys[0]);
                }
                Some(g) => rows.push((keys[0].clone(), g.to_owned())),
                None => rows.push((keys.join(" "), cmd.title())),
            }
            last_group = cmd.group();
        }
        // Long groups like 1/2/.../9 read better as a range
        for row in &mut rows {
            if row.0 == "1/2/3/4/5/6/7/8/9" {
                row.0 = "1..9".into();
            } else if row.0 == "alt+1/alt+2/alt+3/alt+4/alt+5/alt+6/alt+7/alt+8/alt+9" {
                row.0 = "alt+1..9".into();
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(c: char, m: CM) -> CKE {
        CKE::new(CK::Char(c), m)
    }

    #[test]
    fn defaults_parse_and_case_counts() {
        let km = Keymap::new(&BTreeMap::new()).unwrap();
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('h', CM::NONE)), Some(Command::FocusLeft));
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('H', CM::SHIFT)), Some(Command::ResizeLeft));
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('h', CM::SHIFT)), Some(Command::ResizeLeft));
        assert_eq!(km.lookup(KeyContext::Global, &ch('h', CM::ALT)), Some(Command::FocusLeft));
        assert_eq!(km.lookup(KeyContext::Global, &ch('H', CM::ALT | CM::SHIFT)), None);
        assert_eq!(km.lookup(KeyContext::Global, &ch('h', CM::NONE)), None);
        assert_eq!(km.lookup(KeyContext::Prefix, &CKE::new(CK::PageUp, CM::NONE)), Some(Command::ScrollUp));
        assert_eq!(km.lookup(KeyContext::Sidebar, &CKE::new(CK::Enter, CM::NONE)), Some(Command::SidebarOpen));
    }

    #[test]
    fn overrides_replace_and_remove() {
        let mut o = BTreeMap::new();
        o.insert("prefix v".to_owned(), "pane.zoom".to_owned());
        o.insert("prefix x".to_owned(), "none".to_owned());
        o.insert("ctrl+alt+s".to_owned(), "pane.split_down".to_owned());
        let km = Keymap::new(&o).unwrap();
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('v', CM::NONE)), Some(Command::PaneZoom));
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('x', CM::NONE)), None);
        assert_eq!(km.lookup(KeyContext::Global, &ch('s', CM::CONTROL | CM::ALT)), Some(Command::SplitDown));
        assert_eq!(km.keys_for(KeyContext::Prefix, Command::PaneZoom), ["z", "v"]);
    }

    #[test]
    fn bad_overrides_are_errors() {
        let bad = |k: &str, v: &str| Keymap::new(&BTreeMap::from([(k.to_owned(), v.to_owned())])).is_err();
        assert!(bad("prefix v", "pane.nope"));
        assert!(bad("prefix hyper+v", "pane.zoom"));
        assert!(bad("panes v", "pane.zoom"));
        assert!(bad("prefix ", "pane.zoom"));
    }

    #[test]
    fn rows_group_commands() {
        let km = Keymap::new(&BTreeMap::new()).unwrap();
        let rows = km.rows(KeyContext::Prefix, |_| true);
        assert!(rows.contains(&("h/j/k/l".into(), "focus pane".into())));
        assert!(rows.contains(&("1..9".into(), "go to tab".into())));
        assert!(rows.contains(&("v % |".into(), "split right".into())));
        assert!(rows.contains(&(":".into(), "command palette".into())));
    }

    #[test]
    fn parse_and_match() {
        let p = KeySpec::parse("ctrl+space").unwrap();
        assert!(p.matches(&CKE::new(CK::Char(' '), CM::CONTROL)));
        assert!(p.matches(&CKE::new(CK::Char('@'), CM::CONTROL)));
        assert!(!p.matches(&CKE::new(CK::Char(' '), CM::NONE)));
        let b = KeySpec::parse("ctrl+b").unwrap();
        assert!(b.matches(&CKE::new(CK::Char('b'), CM::CONTROL)));
        assert_eq!(b.label(), "ctrl+b");
        assert!(KeySpec::parse("hyper+x").is_err());
    }
}
