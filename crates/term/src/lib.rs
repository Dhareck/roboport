//! Pane terminal: PTY, emulator, input encoding and status detection

pub mod keys;
pub mod osc;
pub mod pty;
pub mod search;
pub mod status;
pub mod vt;

use roboport_proto::{AgentStatus, InputEvent, MouseKind, OuterColors, Size};

use crate::keys::{Modes, encode_focus, encode_key, encode_mouse, encode_paste};
use crate::osc::{OscEvent, OscScanner};
use crate::status::StatusTracker;
use crate::vt::{AlacrittyVt, Vt, VtEvent, VtOptions};

/// Things the runner must act on after feeding output
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    PtyWrite(Vec<u8>),
    Notify {
        title: String,
        body: String,
    },
    ClipboardStore(String),
    /// A hook or the agent says that the work is done; this is a hint
    Done,
}

/// A conversation id is a lower case UUID. A DevVM can send any text, so only this shape is kept
pub fn valid_session_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

const MAX_TITLE: usize = 200;

/// Titles and notification text come from untrusted programs
pub fn sanitize(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect()
}

pub struct PaneTerm {
    vt: Box<dyn Vt>,
    osc: OscScanner,
    status: StatusTracker,
    title: String,
    /// Conversation id that a Claude hook reported; always checked with `valid_session_id`
    claude_session: Option<String>,
}

impl PaneTerm {
    pub fn new(size: Size, opts: VtOptions) -> Self {
        Self {
            vt: Box::new(AlacrittyVt::new(size, opts)),
            osc: OscScanner::default(),
            status: StatusTracker::default(),
            title: String::new(),
            claude_session: None,
        }
    }

    /// The last conversation id from a hook, if one came
    pub fn claude_session(&self) -> Option<&str> {
        self.claude_session.as_deref()
    }

    pub fn vt(&self) -> &dyn Vt {
        &*self.vt
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn status(&self) -> AgentStatus {
        self.status.status()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<TermEvent> {
        let mut out = Vec::new();
        let mut osc = Vec::new();
        self.osc.feed(bytes, &mut osc);
        let mut vt_events = Vec::new();
        self.vt.feed(bytes, &mut vt_events);
        for ev in vt_events {
            match ev {
                VtEvent::PtyWrite(b) => out.push(TermEvent::PtyWrite(b)),
                VtEvent::Title(t) => {
                    self.title = sanitize(t.as_deref().unwrap_or(""));
                    self.status.on_title(&self.title);
                }
                VtEvent::Bell => self.status.on_attention(),
                VtEvent::ClipboardStore(text) => out.push(TermEvent::ClipboardStore(text)),
            }
        }
        for ev in osc {
            match ev {
                OscEvent::Progress(s) => self.status.on_progress(s),
                OscEvent::Wait(kind) if kind == "done" => out.push(TermEvent::Done),
                OscEvent::Wait(kind) if kind.starts_with("session=") => {
                    if let Some(id) = kind.strip_prefix("session=").filter(|id| valid_session_id(id)) {
                        self.claude_session = Some(id.to_owned());
                    }
                }
                OscEvent::Wait(kind) => self.status.on_wait(&kind),
                OscEvent::Notify { title, body } => {
                    self.status.on_attention();
                    out.push(TermEvent::Notify { title: sanitize(&title), body: sanitize(&body) });
                }
            }
        }
        out
    }

    /// Bytes to write to the PTY for a client input event
    pub fn input(&mut self, ev: InputEvent) -> Vec<u8> {
        let modes = self.vt.modes();
        match ev {
            InputEvent::Key(k) => {
                self.status.on_input();
                self.vt.scroll_to_bottom();
                encode_key(k, &modes)
            }
            InputEvent::Paste(text) => {
                self.status.on_input();
                self.vt.scroll_to_bottom();
                encode_paste(&text, &modes)
            }
            InputEvent::Focus(f) => encode_focus(f, &modes),
            InputEvent::Mouse(m) => {
                if let Some(bytes) = encode_mouse(m, &modes) {
                    return bytes;
                }
                self.wheel_fallback(m.kind, &modes)
            }
        }
    }

    /// Wheel without mouse reporting: arrows on the alt screen, else scrollback
    fn wheel_fallback(&mut self, kind: MouseKind, modes: &Modes) -> Vec<u8> {
        let up = match kind {
            MouseKind::ScrollUp => true,
            MouseKind::ScrollDown => false,
            _ => return Vec::new(),
        };
        if modes.alt_screen {
            if !modes.alt_scroll {
                return Vec::new();
            }
            let key = if modes.app_cursor {
                if up { "\x1bOA" } else { "\x1bOB" }
            } else if up {
                "\x1b[A"
            } else {
                "\x1b[B"
            };
            return key.repeat(3).into_bytes();
        }
        self.vt.scroll(if up { 3 } else { -3 });
        Vec::new()
    }

    pub fn scroll(&mut self, delta: i32) {
        self.vt.scroll(delta);
    }

    pub fn search(&mut self, query: &str) {
        self.vt.search_set(query);
    }

    pub fn search_step(&mut self, forward: bool) {
        self.vt.search_step(forward);
    }

    /// Update old matches if it is time; true if they changed
    pub fn search_tick(&mut self) -> bool {
        self.vt.search_tick()
    }

    /// The matches wait for an update
    pub fn search_pending(&self) -> bool {
        self.vt.search_pending()
    }

    pub fn search_end(&mut self) {
        self.vt.search_end();
        self.vt.scroll_to_bottom();
    }

    pub fn resize(&mut self, size: Size) {
        self.vt.resize(size);
    }

    pub fn set_outer_colors(&mut self, colors: OuterColors) {
        self.vt.set_outer_colors(colors);
    }

    pub fn on_exit(&mut self) {
        self.status.on_exit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_have_the_uuid_shape_only() {
        assert!(valid_session_id("08ded164-0078-48e5-9104-466c4a74a73c"));
        for bad in [
            "",
            "08ded164-0078-48e5-9104-466c4a74a73",
            "08DED164-0078-48E5-9104-466C4A74A73C",
            "08ded164-0078-48e5-9104-466c4a74a73c;rm",
            "08ded164_0078_48e5_9104_466c4a74a73c",
            "08ded164-0078-48e5-9104-466c4a74a7zc",
        ] {
            assert!(!valid_session_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_session_hook_keeps_the_last_valid_id() {
        let mut t = PaneTerm::new(Size::new(20, 5), VtOptions { scrollback: 10, clipboard_write: false });
        assert_eq!(t.claude_session(), None);
        let ev = t.feed(b"\x1b]7701;roboport;session=08ded164-0078-48e5-9104-466c4a74a73c\x07");
        assert!(ev.is_empty());
        assert_eq!(t.claude_session(), Some("08ded164-0078-48e5-9104-466c4a74a73c"));
        // A bad id changes nothing, and it does not reach the status tracker
        t.feed(b"\x1b]7701;roboport;session=evil\x07");
        assert_eq!(t.claude_session(), Some("08ded164-0078-48e5-9104-466c4a74a73c"));
        t.feed(b"\x1b]7701;roboport;session=2873f671-3f3d-406e-8468-7aebb93747de\x07");
        assert_eq!(t.claude_session(), Some("2873f671-3f3d-406e-8468-7aebb93747de"));
        assert_eq!(t.status(), AgentStatus::Idle);
    }

    #[test]
    fn done_hook_gives_an_event_and_no_status_change() {
        let mut t = PaneTerm::new(Size::new(20, 5), VtOptions { scrollback: 10, clipboard_write: false });
        let ev = t.feed(b"\x1b]7701;roboport;done\x07");
        assert_eq!(ev, [TermEvent::Done]);
        assert_eq!(t.status(), AgentStatus::Idle);
        // Other kinds still reach the tracker
        let ev = t.feed(b"\x1b]7701;roboport;permission\x07");
        assert!(ev.is_empty());
        assert_eq!(t.status(), AgentStatus::Permission);
    }
}
