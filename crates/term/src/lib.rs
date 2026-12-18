//! Pane terminal: PTY, emulator, input encoding and status detection

pub mod keys;
pub mod kitty;
pub mod osc;
pub mod pty;
pub mod search;
pub mod status;
pub mod vt;

use roboport_proto::{AgentStatus, InputEvent, MouseKind, OuterColors, Size};

use crate::keys::{Modes, encode_focus, encode_key, encode_mouse, encode_paste};
use crate::kitty::{ApcScanner, Images, Item};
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
pub fn valid_conversation_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

const MAX_TITLE: usize = 200;
/// Per call of `feed`: bytes of replies to the program, text for the clipboard, notices
const MAX_REPLIES: usize = 4096;
const MAX_CLIPBOARD: usize = 1024 * 1024;
const MAX_NOTICES: usize = 4;
/// Reply to the OSC 7501 support query: the states and kinds that roboport shows
const PROGRAM_STATUS_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error,clear:kinds=permission,question,auth\x1b\\";

/// Titles and notification text come from untrusted programs
pub fn sanitize(text: &str) -> String {
    text.chars().filter(|c| !roboport_proto::text::is_unsafe_inline(*c)).take(MAX_TITLE).collect()
}

pub struct PaneTerm {
    vt: Box<dyn Vt>,
    osc: OscScanner,
    status: StatusTracker,
    apc: ApcScanner,
    images: Images,
    alt_screen: bool,
    title: String,
    /// Conversation id that a Claude hook reported; always checked with `valid_conversation_id`
    claude_session: Option<String>,
}

impl PaneTerm {
    pub fn new(size: Size, opts: VtOptions) -> Self {
        Self {
            vt: Box::new(AlacrittyVt::new(size, opts)),
            osc: OscScanner::default(),
            status: StatusTracker::default(),
            apc: ApcScanner::default(),
            images: Images::default(),
            alt_screen: false,
            title: String::new(),
            claude_session: None,
        }
    }

    /// The last conversation id from a hook, if one came
    pub fn claude_session(&self) -> Option<&str> {
        self.claude_session.as_deref()
    }

    pub fn images(&self) -> &Images {
        &self.images
    }

    pub fn images_mut(&mut self) -> &mut Images {
        &mut self.images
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
        let cuts = self.osc.feed(bytes, &mut osc);
        let mut vt_events = Vec::new();
        let cut;
        let bytes = if cuts.is_empty() {
            bytes
        } else {
            let mut c = bytes.to_vec();
            cuts.iter().for_each(|&i| c[i] = 0x18);
            cut = c;
            &cut
        };
        if self.images.enabled() {
            let (vt, images) = (&mut self.vt, &mut self.images);
            self.apc.feed(bytes, |item| match item {
                Item::Pass(b) => vt.feed(b, &mut vt_events),
                Item::Apc(apc) => {
                    vt.scroll_to_bottom();
                    let c = vt.cursor();
                    let outcome = images.command(&apc, vt.size(), (c.row, c.col));
                    vt.feed(&outcome.text, &mut vt_events);
                    // In input order: a program sends `CSI c` after the query to find a terminal without support
                    if !outcome.reply.is_empty() {
                        vt_events.push(VtEvent::PtyWrite(outcome.reply));
                    }
                }
            });
        } else {
            // The emulator ignores APC commands by itself
            self.apc.reset();
            self.vt.feed(bytes, &mut vt_events);
        }
        let alt = self.vt.modes().alt_screen;
        if alt != self.alt_screen {
            self.alt_screen = alt;
            self.images.clear_floating();
        }
        // A program that never reads its input would get a reply for each query
        let mut reply_budget = MAX_REPLIES;
        // The program sends `CSI c` after the query to find a terminal without support, so this reply comes first
        if osc.contains(&OscEvent::StatusQuery) {
            reply_budget -= PROGRAM_STATUS_REPLY.len();
            out.push(TermEvent::PtyWrite(PROGRAM_STATUS_REPLY.to_vec()));
        }
        for ev in vt_events {
            match ev {
                VtEvent::PtyWrite(b) => {
                    if b.len() <= reply_budget {
                        reply_budget -= b.len();
                        out.push(TermEvent::PtyWrite(b));
                    }
                }
                VtEvent::Title(t) => {
                    self.title = sanitize(t.as_deref().unwrap_or(""));
                    self.status.on_title(&self.title);
                }
                VtEvent::Bell => self.status.on_attention(),
                VtEvent::ClipboardStore(text) if text.len() <= MAX_CLIPBOARD => {
                    out.push(TermEvent::ClipboardStore(text))
                }
                VtEvent::ClipboardStore(_) => {}
            }
        }
        let mut notices = 0;
        for ev in osc {
            match ev {
                OscEvent::Progress(s) => self.status.on_progress(s),
                OscEvent::Wait(kind) if kind == "done" => out.push(TermEvent::Done),
                OscEvent::Wait(kind) if kind.starts_with("session=") => {
                    if let Some(id) = kind.strip_prefix("session=").filter(|id| valid_conversation_id(id)) {
                        self.claude_session = Some(id.to_owned());
                    }
                }
                OscEvent::Wait(kind) => self.status.on_wait(&kind),
                OscEvent::ProgramStatus { state, kind } => self.status.on_program_status(&state, kind.as_deref()),
                OscEvent::StatusQuery => {}
                // Each notice can start a desktop notification, so a flood is cut
                OscEvent::Notify { .. } if notices >= MAX_NOTICES => {}
                OscEvent::Notify { title, body } => {
                    notices += 1;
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
        self.images.set_cell_size(colors.images);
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
    fn titles_and_cells_lose_reordering_characters() {
        assert_eq!(sanitize("safe\u{202e}txt\u{200b}.exe\u{2066}"), "safetxt.exe");
        let mut t = PaneTerm::new(Size::new(20, 3), VtOptions { scrollback: 10, clipboard_write: false });
        t.feed("a\u{202e}b\u{301}\u{200d}".as_bytes());
        let line = t.vt().line(0);
        assert!(line.iter().all(|c| !roboport_proto::text::is_hidden_format(c.ch)));
        assert!(
            line.iter()
                .all(|c| c.extra.as_deref().is_none_or(|e| !e.chars().any(roboport_proto::text::is_hidden_format)))
        );
    }

    fn term() -> PaneTerm {
        PaneTerm::new(Size::new(40, 5), VtOptions { scrollback: 100, clipboard_write: true })
    }

    #[test]
    fn a_long_osc_string_is_cut_and_the_text_after_it_shows() {
        let mut t = term();
        let mut data = b"\x1b]0;".to_vec();
        data.extend(std::iter::repeat_n(b'a', 10 * 1024 * 1024));
        data.extend(b"\x07visible");
        // Split in 2 parts: the scanner keeps its state between the parts
        let (a, b) = data.split_at(5 * 1024 * 1024);
        t.feed(a);
        t.feed(b);
        assert!(t.title().len() <= 200);
        let text: String = t.vt().line(0).iter().map(|c| c.ch).collect();
        assert!(text.contains("visible") || text.contains("aaaa"), "{text}");
    }

    #[test]
    fn a_normal_title_and_a_long_copy_still_work() {
        let mut t = term();
        t.feed(b"\x1b]0;my title\x07");
        assert_eq!(t.title(), "my title");
        // OSC 52 may be long: 100 KiB of base64 is a valid copy
        let mut copy = b"\x1b]52;c;".to_vec();
        copy.extend(std::iter::repeat_n(b'Q', 100 * 1024));
        copy.push(7);
        assert!(t.feed(&copy).iter().any(|e| matches!(e, TermEvent::ClipboardStore(_))));
    }

    #[test]
    fn replies_and_notices_have_a_limit() {
        let mut t = term();
        let queries = b"\x1b[5n".repeat(10_000);
        let bytes: usize =
            t.feed(&queries).iter().map(|e| if let TermEvent::PtyWrite(b) = e { b.len() } else { 0 }).sum();
        assert!(bytes <= MAX_REPLIES, "{bytes}");
        let notes = b"\x1b]9;a\x07".repeat(1000);
        let n = t.feed(&notes).iter().filter(|e| matches!(e, TermEvent::Notify { .. })).count();
        assert_eq!(n, MAX_NOTICES);
    }

    #[test]
    fn combining_marks_and_links_stay_small() {
        let mut t = term();
        let mut data = b"a".to_vec();
        data.extend("\u{301}".repeat(100_000).as_bytes());
        t.feed(&data);
        assert!(t.vt().line(0)[0].extra.as_ref().is_some_and(|e| e.chars().count() <= 8));
        t.feed(format!("\x1b]8;;https://example.com/{}\x07x\x1b]8;;\x07", "a".repeat(600)).as_bytes());
        assert!(t.vt().line(1).iter().all(|c| c.link.is_none()));
    }

    #[test]
    fn conversation_ids_have_the_uuid_shape_only() {
        assert!(valid_conversation_id("08ded164-0078-48e5-9104-466c4a74a73c"));
        for bad in [
            "",
            "08ded164-0078-48e5-9104-466c4a74a73",
            "08DED164-0078-48E5-9104-466C4A74A73C",
            "08ded164-0078-48e5-9104-466c4a74a73c;rm",
            "08ded164_0078_48e5_9104_466c4a74a73c",
            "08ded164-0078-48e5-9104-466c4a74a7zc",
        ] {
            assert!(!valid_conversation_id(bad), "{bad}");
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
    fn program_status_query_is_answered_before_device_attributes() {
        let mut t = term();
        let ev = t.feed(b"\x1b]7501;?\x07\x1b[c");
        assert_eq!(ev[0], TermEvent::PtyWrite(PROGRAM_STATUS_REPLY.to_vec()));
        assert!(matches!(&ev[1], TermEvent::PtyWrite(b) if b.starts_with(b"\x1b[?")), "{ev:?}");
        t.feed(b"\x1b]7501;state=blocked:kind=question\x1b\\");
        assert_eq!(t.status(), AgentStatus::Question);
        t.feed(b"\x1b]7501;state=working\x07");
        assert_eq!(t.status(), AgentStatus::Working);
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

    fn image_term() -> PaneTerm {
        let mut t = term();
        t.set_outer_colors(OuterColors { images: Some((10, 20)), ..Default::default() });
        t
    }

    fn png_apc(extra: &str) -> Vec<u8> {
        use base64::Engine;
        let mut d = Vec::new();
        let mut enc = png::Encoder::new(&mut d, 20, 40);
        enc.set_color(png::ColorType::Rgba);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(&[0; 20 * 40 * 4]).unwrap();
        wr.finish().unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(d);
        format!("\x1b_Gf=100,{extra};{b64}\x1b\\").into_bytes()
    }

    #[test]
    fn an_image_becomes_placeholder_cells_and_a_reply() {
        let mut t = image_term();
        let mut data = b"hi\r\n".to_vec();
        data.extend(png_apc("a=T,i=3"));
        data.extend(b"after");
        let events = t.feed(&data);
        assert!(events.contains(&TermEvent::PtyWrite(b"\x1b_Gi=3;OK\x1b\\".to_vec())));
        let id = t.images().placements()[0].id;
        // 20 x 40 pixels: 2 columns and 2 rows, from row 1
        for row in 1..3 {
            let line = t.vt().line(row);
            for (col, c) in line.iter().take(2).enumerate() {
                assert_eq!(c.ch, roboport_proto::image::PLACEHOLDER);
                assert_eq!(
                    c.fg,
                    roboport_proto::Color::Rgb(roboport_proto::Rgb {
                        r: (id >> 16) as u8,
                        g: (id >> 8) as u8,
                        b: id as u8
                    })
                );
                let marks = roboport_proto::image::read_marks(c.extra.as_deref().unwrap());
                assert_eq!(marks, Some((row - 1, col as u16)));
            }
        }
        // The text after the image starts at the cursor that the image left
        let text: String = t.vt().line(2).iter().map(|c| c.ch).collect();
        assert!(text.contains("after"), "{text:?}");
        assert_eq!(t.vt().cursor().row, 2);
    }

    #[test]
    fn the_image_reply_comes_before_a_later_device_attributes_reply() {
        let mut t = image_term();
        let mut data = png_apc("a=q,i=31");
        data.extend(b"\x1b[c");
        let replies: Vec<Vec<u8>> = t
            .feed(&data)
            .into_iter()
            .filter_map(|e| if let TermEvent::PtyWrite(b) = e { Some(b) } else { None })
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0], b"\x1b_Gi=31;OK\x1b\\");
    }

    #[test]
    fn images_are_off_without_a_capable_terminal() {
        let mut t = term();
        let events = t.feed(&png_apc("a=T,i=3"));
        assert!(events.is_empty());
        assert!(t.images().placements().is_empty());
        assert!(t.vt().line(0).iter().all(|c| c.ch == ' '));
    }

    #[test]
    fn an_image_command_split_in_reads_works() {
        let mut t = image_term();
        let data = png_apc("a=T,i=4");
        let mut events = Vec::new();
        for chunk in data.chunks(7) {
            events.extend(t.feed(chunk));
        }
        assert_eq!(events, vec![TermEvent::PtyWrite(b"\x1b_Gi=4;OK\x1b\\".to_vec())]);
        assert_eq!(t.images().placements().len(), 1);
    }

    #[test]
    fn the_image_scrolls_with_the_text() {
        let mut t = image_term();
        t.feed(&png_apc("a=T,i=3,q=2"));
        t.feed(b"\r\n\r\n\r\n\r\n\r\n\r\n");
        // 2 image rows plus 6 lines in a screen of 5 rows: the image is in the history
        assert!(t.vt().line(0).iter().all(|c| c.ch == ' '));
    }
}
