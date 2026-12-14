//! Key conversion and key specs like "ctrl+space"

use anyhow::{Result, bail};
use crossterm::event::{KeyCode as CK, KeyEvent as CKE, KeyModifiers as CM};
use roboport_proto::{KeyCode, KeyEvent, mods};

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
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
                CK::F(f[1..].parse().unwrap())
            }
            _ if key.chars().count() == 1 => CK::Char(key.chars().next().unwrap()),
            other => bail!("unknown key '{other}' in key '{spec}'"),
        };
        Ok(Self { code, mods })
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
        match self.code {
            CK::Char(' ') => s.push_str("space"),
            CK::Char(c) => s.push(c),
            other => s.push_str(&format!("{other:?}").to_lowercase()),
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
