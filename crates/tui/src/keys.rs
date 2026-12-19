//! Key conversion, keys in vim notation like "<c-space>", and the key map of the commands

use anyhow::{Result, bail};
use crossterm::event::{KeyCode as CK, KeyEvent as CKE, KeyModifiers as CM};
use roboport_proto::{KeyCode, KeyEvent, mods};

use roboport_core::config::Keys;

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
    /// One key in vim notation: `v`, `H` (shift+h), `<c-a>`, `<a-h>`, `<s-tab>`, `<cr>`, `<lt>`
    pub fn parse(spec: &str) -> Result<Self> {
        let hint = "write keys in vim notation, for example v, H, <c-space>, <a-h> or <cr>";
        let mut chars = spec.chars();
        let (Some(first), rest) = (chars.next(), chars.as_str()) else { bail!("empty key; {hint}") };
        if rest.is_empty() {
            return Ok(Self::norm(CK::Char(first), CM::NONE));
        }
        let Some(mut inner) = spec.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
            bail!("unknown key '{spec}'; {hint}");
        };
        let mut mods = CM::NONE;
        // A modifier is one letter and a dash; the key name follows the last one
        while let Some((m, tail)) = inner.split_once('-')
            && m.len() == 1
            && !tail.is_empty()
        {
            mods |= match m.to_ascii_lowercase().as_str() {
                "c" => CM::CONTROL,
                "a" | "m" => CM::ALT,
                "s" => CM::SHIFT,
                "d" => CM::SUPER,
                _ => bail!("unknown modifier '{m}-' in key '{spec}'; use c-, a-, m-, s- or d-"),
            };
            inner = tail;
        }
        let code = match inner.to_ascii_lowercase().as_str() {
            "space" => CK::Char(' '),
            "cr" | "enter" | "return" => CK::Enter,
            "tab" => CK::Tab,
            "esc" => CK::Esc,
            "bs" => CK::Backspace,
            "del" => CK::Delete,
            "insert" => CK::Insert,
            "up" => CK::Up,
            "down" => CK::Down,
            "left" => CK::Left,
            "right" => CK::Right,
            "home" => CK::Home,
            "end" => CK::End,
            "pageup" => CK::PageUp,
            "pagedown" => CK::PageDown,
            "lt" => CK::Char('<'),
            "gt" => CK::Char('>'),
            "bar" => CK::Char('|'),
            "bslash" => CK::Char('\\'),
            "minus" => CK::Char('-'),
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
                CK::F(f[1..].parse().unwrap())
            }
            _ if inner.chars().count() == 1 => CK::Char(inner.chars().next().unwrap()),
            other => bail!("unknown key name '{other}' in key '{spec}'; {hint}"),
        };
        Ok(Self::norm(code, mods))
    }

    /// The `ctrl+c` form of `roboport thread send -k`
    pub fn parse_plus(spec: &str) -> Result<Self> {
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
            CK::Tab if mods.contains(CM::SHIFT) => Self { code: CK::BackTab, mods: mods - CM::SHIFT },
            CK::BackTab => Self { code, mods: mods - CM::SHIFT },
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

    /// The key in vim notation, like `v`, `H`, `<c-space>` or `<cr>`
    pub fn label(&self) -> String {
        let (name, shift) = match self.code {
            CK::Char(' ') => ("space".to_owned(), false),
            CK::Char('<') => ("lt".to_owned(), false),
            CK::Char('>') if !self.mods.is_empty() => ("gt".to_owned(), false),
            CK::Char('-') if !self.mods.is_empty() => ("minus".to_owned(), false),
            CK::Char(c) if self.mods.is_empty() => return c.to_string(),
            CK::Char(c) => (c.to_string(), false),
            CK::Enter => ("cr".to_owned(), false),
            CK::Backspace => ("bs".to_owned(), false),
            CK::Delete => ("del".to_owned(), false),
            CK::BackTab => ("tab".to_owned(), true),
            CK::F(n) => (format!("f{n}"), false),
            other => (format!("{other:?}").to_lowercase(), false),
        };
        let mut s = String::from("<");
        for (m, p) in [(CM::CONTROL, "c-"), (CM::ALT, "a-"), (CM::SUPER, "d-")] {
            if self.mods.contains(m) {
                s.push_str(p);
            }
        }
        if shift || self.mods.contains(CM::SHIFT) {
            s.push_str("s-");
        }
        s.push_str(&name);
        s.push('>');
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

/// The default bindings of `[keys]`: direct keys and keys after `<prefix>`
const DEFAULTS: &[(&str, Command)] = {
    use Command::*;
    &[
        ("<prefix>c", ThreadNew),
        ("<prefix>t", TabNew),
        ("<prefix>v", SplitRight),
        ("<prefix>%", SplitRight),
        ("<prefix>|", SplitRight),
        ("<prefix>s", SplitDown),
        ("<prefix>\"", SplitDown),
        ("<prefix>-", SplitDown),
        ("<prefix>x", PaneClose),
        ("<prefix>z", PaneZoom),
        ("<prefix>h", FocusLeft),
        ("<prefix>j", FocusDown),
        ("<prefix>k", FocusUp),
        ("<prefix>l", FocusRight),
        ("<prefix>H", ResizeLeft),
        ("<prefix>J", ResizeDown),
        ("<prefix>K", ResizeUp),
        ("<prefix>L", ResizeRight),
        ("<prefix>[", TabPrev),
        ("<prefix>]", TabNext),
        ("<prefix>{", TabMoveLeft),
        ("<prefix>}", TabMoveRight),
        ("<prefix>1", TabSelect(0)),
        ("<prefix>2", TabSelect(1)),
        ("<prefix>3", TabSelect(2)),
        ("<prefix>4", TabSelect(3)),
        ("<prefix>5", TabSelect(4)),
        ("<prefix>6", TabSelect(5)),
        ("<prefix>7", TabSelect(6)),
        ("<prefix>8", TabSelect(7)),
        ("<prefix>9", TabSelect(8)),
        ("<prefix>n", ThreadNext),
        ("<prefix>p", ThreadPrev),
        ("<prefix>f", ThreadFind),
        ("<prefix>w", ThreadFind),
        ("<prefix>r", ThreadRename),
        ("<prefix>X", ThreadKill),
        ("<prefix>D", ThreadDone),
        ("<prefix>G", DevvmReview),
        ("<prefix>g", DevvmFetch),
        ("<prefix><pageup>", ScrollUp),
        ("<prefix>u", ScrollUp),
        ("<prefix><pagedown>", ScrollDown),
        ("<prefix>/", Search),
        ("<prefix>b", SidebarToggle),
        ("<prefix>e", SidebarFocus),
        ("<prefix>:", PaletteOpen),
        ("<prefix>?", Help),
        ("<prefix>q", Quit),
        ("<prefix>d", Quit),
        ("<a-h>", FocusLeft),
        ("<a-j>", FocusDown),
        ("<a-k>", FocusUp),
        ("<a-l>", FocusRight),
        ("<a-n>", ThreadNext),
        ("<a-p>", ThreadPrev),
        ("<a-1>", TabSelect(0)),
        ("<a-2>", TabSelect(1)),
        ("<a-3>", TabSelect(2)),
        ("<a-4>", TabSelect(3)),
        ("<a-5>", TabSelect(4)),
        ("<a-6>", TabSelect(5)),
        ("<a-7>", TabSelect(6)),
        ("<a-8>", TabSelect(7)),
        ("<a-9>", TabSelect(8)),
    ]
};

/// The default bindings of `[keys.sidebar]`
const SIDEBAR_DEFAULTS: &[(&str, Command)] = {
    use Command::*;
    &[
        ("j", SidebarDown),
        ("<down>", SidebarDown),
        ("k", SidebarUp),
        ("<up>", SidebarUp),
        ("<cr>", SidebarOpen),
        ("o", SidebarOpen),
        ("O", SidebarOpen),
        ("<space>", SidebarFold),
        ("<tab>", SidebarFold),
        ("f", SidebarFold),
        ("F", SidebarFold),
        ("l", SidebarLeave),
        ("<right>", SidebarLeave),
        ("<esc>", SidebarLeave),
        ("c", ThreadNew),
        ("n", ThreadNew),
        ("/", ThreadFind),
        ("r", ThreadRename),
        ("R", ThreadRename),
        ("d", ThreadDone),
        ("D", ThreadDone),
        ("a", ThreadArchive),
        ("A", ThreadArchive),
        ("x", ThreadKill),
        ("X", ThreadKill),
    ]
};

/// Key bindings of all commands
#[derive(Clone, Debug)]
pub struct Keymap {
    binds: Vec<(KeyContext, KeySpec, Command)>,
}

/// A binding of `[keys]` in vim notation: `<prefix>v` after the prefix key, or a direct key like `<a-h>`
pub fn parse_binding(spec: &str) -> Result<(KeyContext, KeySpec)> {
    let spec = spec.trim();
    let tag = "<prefix>";
    match spec.get(..tag.len()) {
        Some(head) if head.eq_ignore_ascii_case(tag) => {
            let key = &spec[tag.len()..];
            if key.is_empty() {
                bail!("no key after <prefix> in '{spec}'");
            }
            Ok((KeyContext::Prefix, KeySpec::parse(key)?))
        }
        _ => Ok((KeyContext::Global, KeySpec::parse(spec)?)),
    }
}

impl Keymap {
    /// The defaults, changed by the `[keys]` table: key -> command id, or "none"
    pub fn new(keys: &Keys) -> Result<Self> {
        let mut binds = Vec::new();
        for (spec, cmd) in DEFAULTS {
            let (ctx, k) = parse_binding(spec).expect("default key binding");
            binds.push((ctx, k, *cmd));
        }
        for (spec, cmd) in SIDEBAR_DEFAULTS {
            binds.push((KeyContext::Sidebar, KeySpec::parse(spec).expect("default sidebar key"), *cmd));
        }
        let mut map = Self { binds };
        for (spec, id) in &keys.main {
            let (ctx, key) = parse_binding(spec).map_err(|e| anyhow::anyhow!("[keys]: {e}"))?;
            map.set(ctx, key, id, spec, "[keys]")?;
        }
        for (spec, id) in &keys.sidebar {
            let key = KeySpec::parse(spec.trim()).map_err(|e| anyhow::anyhow!("[keys.sidebar]: {e}"))?;
            map.set(KeyContext::Sidebar, key, id, spec, "[keys.sidebar]")?;
        }
        Ok(map)
    }

    /// Replace the binding of a key; "none" removes it
    fn set(&mut self, ctx: KeyContext, key: KeySpec, id: &str, spec: &str, table: &str) -> Result<()> {
        let cmd = match id.trim() {
            "none" => None,
            id => match Command::from_id(id) {
                Some(c) => Some(c),
                None => bail!("{table}: unknown command '{id}' for key '{spec}'"),
            },
        };
        self.binds.retain(|(c, k, _)| !(*c == ctx && *k == key));
        if let Some(cmd) = cmd {
            self.binds.push((ctx, key, cmd));
        }
        Ok(())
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
        // Commands of one group next to each other in the table make one block
        let mut blocks: Vec<(Option<&str>, Vec<RowCmd>)> = Vec::new();
        for &cmd in Command::ALL {
            let keys = self.keys_for(ctx, cmd);
            if keys.is_empty() || !show(cmd) {
                continue;
            }
            let c = RowCmd { first: keys[0].clone(), all: keys.join(" "), title: cmd.title() };
            match (cmd.group(), blocks.last_mut()) {
                (Some(g), Some((Some(last), v))) if *last == g => v.push(c),
                (group, _) => blocks.push((group, vec![c])),
            }
        }
        let mut rows = Vec::new();
        for (group, cmds) in blocks {
            let firsts: Vec<&str> = cmds.iter().map(|c| c.first.as_str()).collect();
            let joined = firsts.join("/");
            match group {
                // Long groups like 1/2/.../9 read better as a range
                Some(g) if firsts.len() > 4 => {
                    rows.push((format!("{}..{}", firsts[0], firsts[firsts.len() - 1]), g.to_owned()))
                }
                Some(g) if joined.len() <= MAX_GROUP_KEYS => rows.push((joined, g.to_owned())),
                // No group, or named keys that make a wide group: one row for each command
                _ => rows.extend(cmds.into_iter().map(|c| (c.all, c.title))),
            }
        }
        rows
    }
}

/// One command of a help row block
struct RowCmd {
    first: String,
    all: String,
    title: String,
}

/// Widest key text of a joined help row, like `h/j/k/l`
const MAX_GROUP_KEYS: usize = 12;

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(c: char, m: CM) -> CKE {
        CKE::new(CK::Char(c), m)
    }

    fn keys(main: &[(&str, &str)], sidebar: &[(&str, &str)]) -> Keys {
        let map = |v: &[(&str, &str)]| v.iter().map(|(k, c)| (k.to_string(), c.to_string())).collect();
        Keys { main: map(main), sidebar: map(sidebar) }
    }

    #[test]
    fn defaults_parse_and_case_counts() {
        let km = Keymap::new(&Keys::default()).unwrap();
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
        let k = keys(
            &[("<prefix>v", "pane.zoom"), ("<PREFIX>x", "none"), ("<c-a-s>", "pane.split_down")],
            &[("r", "thread.archive")],
        );
        let km = Keymap::new(&k).unwrap();
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('v', CM::NONE)), Some(Command::PaneZoom));
        assert_eq!(km.lookup(KeyContext::Prefix, &ch('x', CM::NONE)), None);
        assert_eq!(km.lookup(KeyContext::Global, &ch('s', CM::CONTROL | CM::ALT)), Some(Command::SplitDown));
        assert_eq!(km.lookup(KeyContext::Sidebar, &ch('r', CM::NONE)), Some(Command::ThreadArchive));
        assert_eq!(km.keys_for(KeyContext::Prefix, Command::PaneZoom), ["z", "v"]);
    }

    #[test]
    fn bad_overrides_are_errors() {
        let bad = |k: &str, v: &str| Keymap::new(&keys(&[(k, v)], &[])).is_err();
        assert!(bad("<prefix>v", "pane.nope"));
        assert!(bad("<prefix><x-v>", "pane.zoom"));
        assert!(bad("prefix v", "pane.zoom"));
        assert!(bad("alt+h", "pane.zoom"));
        assert!(bad("<prefix>", "pane.zoom"));
        assert!(bad("<prefix>vv", "pane.zoom"));
        assert!(Keymap::new(&keys(&[], &[("<prefix>r", "thread.rename")])).is_err());
    }

    #[test]
    fn rows_group_commands() {
        let km = Keymap::new(&Keys::default()).unwrap();
        let rows = km.rows(KeyContext::Prefix, |_| true);
        assert!(rows.contains(&("h/j/k/l".into(), "focus pane".into())));
        assert!(rows.contains(&("1..9".into(), "go to tab".into())));
        assert!(rows.contains(&("v % |".into(), "split right".into())));
        assert!(rows.contains(&(":".into(), "command palette".into())));
        assert!(rows.contains(&("<pageup> u".into(), "scroll up".into())));
        let rows = km.rows(KeyContext::Global, |_| true);
        assert!(rows.contains(&("<a-1>..<a-9>".into(), "go to tab".into())));
        assert!(rows.contains(&("<a-n>/<a-p>".into(), "next/prev thread".into())));
        assert!(rows.contains(&("<a-h>".into(), "focus pane left".into())));
    }

    #[test]
    fn vim_notation() {
        let p = |s: &str| KeySpec::parse(s).unwrap();
        let k = |code, mods| KeySpec::norm(code, mods);
        assert_eq!(p("<c-a>"), k(CK::Char('a'), CM::CONTROL));
        assert_eq!(p("<C-a>"), k(CK::Char('a'), CM::CONTROL));
        assert_eq!(p("<a-a>"), k(CK::Char('a'), CM::ALT));
        assert_eq!(p("<m-a>"), p("<a-a>"));
        assert_eq!(p("A"), k(CK::Char('a'), CM::SHIFT));
        assert_eq!(p("<s-a>"), p("A"));
        assert_eq!(p("<a-H>"), k(CK::Char('h'), CM::ALT | CM::SHIFT));
        assert_eq!(p("<CR>"), k(CK::Enter, CM::NONE));
        assert_eq!(p("<s-tab>"), k(CK::BackTab, CM::SHIFT));
        assert_eq!(p("<lt>"), k(CK::Char('<'), CM::NONE));
        assert_eq!(p("<a-->"), k(CK::Char('-'), CM::ALT));
        assert_eq!(p("<f5>"), k(CK::F(5), CM::NONE));
        for bad in ["ctrl+a", "<c-a", "<x-a>", "<nope>", "<f99>", "ab", ""] {
            assert!(KeySpec::parse(bad).is_err(), "{bad}");
        }
        for s in ["v", "H", "<c-space>", "<a-h>", "<c-a-s>", "<cr>", "<s-tab>", "<lt>", "<pageup>", "<a-minus>"] {
            assert_eq!(p(s).label(), s);
            assert_eq!(p(&p(s).label()), p(s));
        }
    }

    #[test]
    fn prefix_matches_loosely() {
        let p = KeySpec::parse("<c-space>").unwrap();
        assert!(p.matches(&CKE::new(CK::Char(' '), CM::CONTROL)));
        assert!(p.matches(&CKE::new(CK::Char('@'), CM::CONTROL)));
        assert!(!p.matches(&CKE::new(CK::Char(' '), CM::NONE)));
        let b = KeySpec::parse("<c-b>").unwrap();
        assert!(b.matches(&CKE::new(CK::Char('b'), CM::CONTROL)));
        assert_eq!(b.label(), "<c-b>");
    }

    #[test]
    fn send_keys_keep_the_plus_form() {
        assert_eq!(KeySpec::parse_plus("ctrl+c").unwrap(), KeySpec::parse("<c-c>").unwrap());
        assert!(KeySpec::parse_plus("hyper+x").is_err());
    }
}
