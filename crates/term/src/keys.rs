//! Encodes key, mouse, paste and focus events into the bytes that the program in a pane expects,
//! based on the modes that program has enabled

use roboport_proto::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseKind, mods};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modes {
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    pub mouse_click: bool,
    pub mouse_drag: bool,
    pub mouse_motion: bool,
    pub sgr_mouse: bool,
    pub alt_screen: bool,
    pub alt_scroll: bool,
    /// Kitty keyboard protocol flags
    pub kitty_disambiguate: bool,
    pub kitty_all_as_esc: bool,
}

impl Modes {
    pub fn mouse_reporting(&self) -> bool {
        self.mouse_click || self.mouse_drag || self.mouse_motion
    }
}

fn mod_param(m: u8) -> u8 {
    1 + (m & (mods::SHIFT | mods::ALT | mods::CTRL | mods::SUPER))
}

fn csi_u(code: u32, m: u8) -> Vec<u8> {
    if mod_param(m) == 1 {
        format!("\x1b[{code}u").into_bytes()
    } else {
        format!("\x1b[{code};{}u", mod_param(m)).into_bytes()
    }
}

/// CSI 1;m X for cursor keys, SS3 or CSI X without modifiers
fn cursor_key(letter: char, m: u8, app: bool) -> Vec<u8> {
    if m == 0 {
        if app { format!("\x1bO{letter}") } else { format!("\x1b[{letter}") }.into_bytes()
    } else {
        format!("\x1b[1;{}{letter}", mod_param(m)).into_bytes()
    }
}

fn tilde_key(n: u8, m: u8) -> Vec<u8> {
    if m == 0 { format!("\x1b[{n}~").into_bytes() } else { format!("\x1b[{n};{}~", mod_param(m)).into_bytes() }
}

fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '7' | '/' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn with_alt(m: u8, mut bytes: Vec<u8>) -> Vec<u8> {
    if m & mods::ALT != 0 {
        bytes.insert(0, 0x1b);
    }
    bytes
}

pub fn encode_key(k: KeyEvent, modes: &Modes) -> Vec<u8> {
    let m = k.mods;
    let kitty = modes.kitty_disambiguate || modes.kitty_all_as_esc;
    let non_shift = m & !mods::SHIFT;

    match k.code {
        KeyCode::Char(c) => {
            if modes.kitty_all_as_esc || (kitty && non_shift != 0) {
                return csi_u(c.to_lowercase().next().unwrap_or(c) as u32, m);
            }
            if m & mods::CTRL != 0
                && let Some(b) = ctrl_byte(c)
            {
                return with_alt(m, vec![b]);
            }
            let mut buf = [0u8; 4];
            with_alt(m, c.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        KeyCode::Enter => {
            if kitty && (m != 0 || modes.kitty_all_as_esc) {
                csi_u(13, m)
            } else {
                with_alt(m, b"\r".to_vec())
            }
        }
        KeyCode::Tab => {
            if kitty && (m != 0 || modes.kitty_all_as_esc) {
                csi_u(9, m)
            } else if m & mods::SHIFT != 0 {
                b"\x1b[Z".to_vec()
            } else {
                with_alt(m, b"\t".to_vec())
            }
        }
        KeyCode::BackTab => {
            if kitty {
                csi_u(9, m | mods::SHIFT)
            } else {
                b"\x1b[Z".to_vec()
            }
        }
        KeyCode::Backspace => {
            if kitty && (m != 0 || modes.kitty_all_as_esc) {
                csi_u(127, m)
            } else if m & mods::CTRL != 0 {
                with_alt(m, vec![0x08])
            } else {
                with_alt(m, vec![0x7f])
            }
        }
        KeyCode::Esc => {
            if kitty {
                csi_u(27, m)
            } else {
                with_alt(m, vec![0x1b])
            }
        }
        KeyCode::Up => cursor_key('A', m, modes.app_cursor),
        KeyCode::Down => cursor_key('B', m, modes.app_cursor),
        KeyCode::Right => cursor_key('C', m, modes.app_cursor),
        KeyCode::Left => cursor_key('D', m, modes.app_cursor),
        KeyCode::Home => cursor_key('H', m, modes.app_cursor),
        KeyCode::End => cursor_key('F', m, modes.app_cursor),
        KeyCode::Insert => tilde_key(2, m),
        KeyCode::Delete => tilde_key(3, m),
        KeyCode::PageUp => tilde_key(5, m),
        KeyCode::PageDown => tilde_key(6, m),
        KeyCode::F(n @ 1..=4) => {
            let letter = (b'P' + n - 1) as char;
            if m == 0 {
                format!("\x1bO{letter}").into_bytes()
            } else {
                format!("\x1b[1;{}{letter}", mod_param(m)).into_bytes()
            }
        }
        KeyCode::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde_key(CODES[(n - 5) as usize], m)
        }
        KeyCode::F(_) => Vec::new(),
    }
}

pub fn encode_paste(text: &str, modes: &Modes) -> Vec<u8> {
    // A pasted ESC could end bracketed paste early and inject keys
    let clean: String = text.chars().filter(|&c| c != '\x1b').collect();
    if modes.bracketed_paste {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

pub fn encode_focus(focused: bool, modes: &Modes) -> Vec<u8> {
    match (modes.focus_events, focused) {
        (false, _) => Vec::new(),
        (true, true) => b"\x1b[I".to_vec(),
        (true, false) => b"\x1b[O".to_vec(),
    }
}

/// Bytes for the program, or None when the program does not want mouse events
pub fn encode_mouse(ev: MouseEvent, modes: &Modes) -> Option<Vec<u8>> {
    let btn = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, release) = match ev.kind {
        MouseKind::Down(b) if modes.mouse_reporting() => (btn(b), false),
        MouseKind::Up(b) if modes.mouse_reporting() => (btn(b), true),
        MouseKind::Drag(b) if modes.mouse_drag || modes.mouse_motion => (btn(b) + 32, false),
        MouseKind::Moved if modes.mouse_motion => (3 + 32, false),
        MouseKind::ScrollUp if modes.mouse_reporting() => (64, false),
        MouseKind::ScrollDown if modes.mouse_reporting() => (65, false),
        _ => return None,
    };
    let mut code = code;
    if ev.mods & mods::SHIFT != 0 {
        code += 4;
    }
    if ev.mods & mods::ALT != 0 {
        code += 8;
    }
    if ev.mods & mods::CTRL != 0 {
        code += 16;
    }
    let (x, y) = (ev.col as u32 + 1, ev.row as u32 + 1);
    if modes.sgr_mouse {
        let end = if release { 'm' } else { 'M' };
        Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
    } else {
        let code = if release { 3 + (code & !3) } else { code };
        if x > 223 || y > 223 {
            return None;
        }
        Some(vec![0x1b, b'[', b'M', 32 + code, 32 + x as u8, 32 + y as u8])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, m: u8, modes: &Modes) -> Vec<u8> {
        encode_key(KeyEvent::new(code, m), modes)
    }

    #[test]
    fn legacy_keys() {
        let m = Modes::default();
        assert_eq!(key(KeyCode::Char('a'), 0, &m), b"a");
        assert_eq!(key(KeyCode::Char('c'), mods::CTRL, &m), [3]);
        assert_eq!(key(KeyCode::Char('x'), mods::ALT, &m), b"\x1bx");
        assert_eq!(key(KeyCode::Enter, 0, &m), b"\r");
        assert_eq!(key(KeyCode::Up, 0, &m), b"\x1b[A");
        assert_eq!(key(KeyCode::Up, mods::CTRL, &m), b"\x1b[1;5A");
        assert_eq!(key(KeyCode::Tab, mods::SHIFT, &m), b"\x1b[Z");
        assert_eq!(key(KeyCode::F(5), 0, &m), b"\x1b[15~");
        let app = Modes { app_cursor: true, ..m };
        assert_eq!(key(KeyCode::Up, 0, &app), b"\x1bOA");
    }

    #[test]
    fn kitty_keys() {
        let m = Modes { kitty_disambiguate: true, ..Default::default() };
        assert_eq!(key(KeyCode::Enter, mods::SHIFT, &m), b"\x1b[13;2u");
        assert_eq!(key(KeyCode::Enter, 0, &m), b"\r");
        assert_eq!(key(KeyCode::Esc, 0, &m), b"\x1b[27u");
        assert_eq!(key(KeyCode::Char('c'), mods::CTRL, &m), b"\x1b[99;5u");
        assert_eq!(key(KeyCode::Char('A'), mods::SHIFT, &m), b"A");
    }

    #[test]
    fn paste_strips_escape() {
        let m = Modes { bracketed_paste: true, ..Default::default() };
        assert_eq!(encode_paste("a\x1b[201~b", &m), b"\x1b[200~a[201~b\x1b[201~");
    }

    #[test]
    fn mouse_only_when_requested() {
        let ev = MouseEvent { kind: MouseKind::Down(MouseButton::Left), col: 4, row: 2, mods: 0 };
        assert_eq!(encode_mouse(ev, &Modes::default()), None);
        let m = Modes { mouse_click: true, sgr_mouse: true, ..Default::default() };
        assert_eq!(encode_mouse(ev, &m).unwrap(), b"\x1b[<0;5;3M");
    }
}
