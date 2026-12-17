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
}

impl PaneTerm {
    pub fn new(size: Size, opts: VtOptions) -> Self {
        Self {
            vt: Box::new(AlacrittyVt::new(size, opts)),
            osc: OscScanner::default(),
            status: StatusTracker::default(),
            title: String::new(),
        }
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
