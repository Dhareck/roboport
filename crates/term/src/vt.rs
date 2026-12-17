//! Terminal emulator backends behind one trait

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Row;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell as TermCell, Flags};
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::{self, NamedColor, Processor};
use roboport_proto::{Cell, Color, Cursor, CursorShape, OuterColors, Rgb, SearchInfo, Size, flags};

use crate::keys::Modes;
use crate::search::{self, Search};
use roboport_proto::text::is_hidden_format;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VtEvent {
    /// Reply to the program (device status, color queries)
    PtyWrite(Vec<u8>),
    /// None resets the title
    Title(Option<String>),
    Bell,
    ClipboardStore(String),
}

pub trait Vt: Send {
    fn feed(&mut self, bytes: &[u8], out: &mut Vec<VtEvent>);
    fn resize(&mut self, size: Size);
    fn size(&self) -> Size;
    /// One row of the current view
    fn line(&self, row: u16) -> Vec<Cell>;
    /// Hash of one row: equal rows give equal hashes, without building the cells
    fn line_hash(&self, row: u16) -> u64;
    fn cursor(&self) -> Cursor;
    fn modes(&self) -> Modes;
    /// Positive goes up into history
    fn scroll(&mut self, delta: i32);
    fn scroll_to_bottom(&mut self);
    fn display_offset(&self) -> u32;
    fn set_outer_colors(&mut self, colors: OuterColors);
    /// Find a query in the scrollback and the visible rows, and show the last match.
    /// An empty query ends the search
    fn search_set(&mut self, query: &str);
    /// Show the next (down) or previous (up) match; it wraps around
    fn search_step(&mut self, forward: bool);
    fn search_end(&mut self);
    fn search_info(&self) -> Option<SearchInfo>;
    /// Find the matches again, if output changed the grid and enough time has passed.
    /// Returns true if the matches changed
    fn search_tick(&mut self) -> bool;
    /// The matches are older than the grid
    fn search_pending(&self) -> bool;
}

#[derive(Clone, Copy)]
struct Dims {
    cols: usize,
    lines: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

pub struct AlacrittyVt {
    term: Term<Listener>,
    parser: Processor,
    events: Listener,
    outer: OuterColors,
    search: Option<Search>,
    refresh: Refresh,
}

pub struct VtOptions {
    pub scrollback: usize,
    /// Allow OSC 52 clipboard writes. Reads are never allowed
    pub clipboard_write: bool,
}

/// When the matches are due for a new search
///
/// A search over a large scrollback is slow, so output only marks the matches as old.
/// The next search waits for a few times the cost of the last one.
struct Refresh {
    /// Lines that the grid scrolled since the last search
    pending_shift: i32,
    stale: bool,
    cost: Duration,
    done: Instant,
}

impl Default for Refresh {
    fn default() -> Self {
        Self { pending_shift: 0, stale: false, cost: Duration::ZERO, done: Instant::now() }
    }
}

/// Wait this many times the cost of a search before the next one
const REFRESH_WAIT: u32 = 4;

impl AlacrittyVt {
    /// One row of the current view, with the scrollback offset
    fn row(&self, row: u16) -> &Row<TermCell> {
        let grid = self.term.grid();
        &grid[Line(row as i32 - grid.display_offset() as i32)]
    }

    pub fn new(size: Size, opts: VtOptions) -> Self {
        let config = Config {
            scrolling_history: opts.scrollback,
            kitty_keyboard: true,
            osc52: if opts.clipboard_write { Osc52::OnlyCopy } else { Osc52::Disabled },
            ..Config::default()
        };
        let events = Listener::default();
        let dims = Dims { cols: size.cols.max(2) as usize, lines: size.rows.max(1) as usize };
        Self {
            term: Term::new(config, &dims, events.clone()),
            parser: Processor::new(),
            events,
            outer: OuterColors::default(),
            search: None,
            refresh: Refresh::default(),
        }
    }

    /// Find the matches again after the grid changed; the current match stays near its line
    fn refresh_search(&mut self, shift: i32) {
        let Some(s) = &mut self.search else { return };
        let start = Instant::now();
        let old = s.current.map(|i| s.matches[i].line() - shift);
        s.set_matches(search::find(self.term.grid(), &s.query));
        s.current = old.and_then(|l| s.nearest(l));
        self.refresh = Refresh { pending_shift: 0, stale: false, cost: start.elapsed(), done: Instant::now() };
    }

    /// Scroll so that the current match shows; a match in view stays where it is
    fn reveal(&mut self) {
        let Some(m) = self.search.as_ref().and_then(|s| s.current.map(|i| &s.matches[i])) else { return };
        let line = m.line();
        let rows = self.term.screen_lines() as i32;
        let offset = self.term.grid().display_offset() as i32;
        let row = line + offset;
        if (0..rows).contains(&row) {
            return;
        }
        let target = (rows / 2 - line).max(0);
        self.term.scroll_display(Scroll::Delta(target - offset));
    }

    /// Search flags of a cell
    fn match_flags(&self, line: i32, x: usize) -> u16 {
        match self.search.as_ref().and_then(|s| s.at(line, x)) {
            Some(true) => flags::MATCH | flags::MATCH_CURRENT,
            Some(false) => flags::MATCH,
            None => 0,
        }
    }

    /// Answer for a color query: the real terminal's color, or a sane default
    fn color_for(&self, index: usize) -> ansi::Rgb {
        let to = |c: Rgb| ansi::Rgb { r: c.r, g: c.g, b: c.b };
        let fallback = |v: u8| ansi::Rgb { r: v, g: v, b: v };
        match index {
            0..=15 => self.outer.palette[index].map(to).unwrap_or_else(|| default_palette(index)),
            256 => self.outer.fg.map(to).unwrap_or(fallback(0xdd)),
            257 => self.outer.bg.map(to).unwrap_or(fallback(0x11)),
            _ => self.outer.fg.map(to).unwrap_or(fallback(0xdd)),
        }
    }
}

fn default_palette(i: usize) -> ansi::Rgb {
    const P: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    let (r, g, b) = P[i];
    ansi::Rgb { r, g, b }
}

fn map_color(c: ansi::Color) -> Color {
    match c {
        ansi::Color::Spec(rgb) => Color::Rgb(Rgb { r: rgb.r, g: rgb.g, b: rgb.b }),
        ansi::Color::Indexed(i) => Color::Indexed(i),
        ansi::Color::Named(n) => {
            let i = n as usize;
            if i < 16 {
                Color::Indexed(i as u8)
            } else {
                match n {
                    NamedColor::DimBlack
                    | NamedColor::DimRed
                    | NamedColor::DimGreen
                    | NamedColor::DimYellow
                    | NamedColor::DimBlue
                    | NamedColor::DimMagenta
                    | NamedColor::DimCyan
                    | NamedColor::DimWhite => Color::Indexed((n as usize - NamedColor::DimBlack as usize) as u8),
                    _ => Color::Default,
                }
            }
        }
    }
}

fn map_flags(f: Flags) -> u16 {
    let mut out = 0;
    let pairs = [
        (Flags::BOLD, flags::BOLD),
        (Flags::DIM, flags::DIM),
        (Flags::ITALIC, flags::ITALIC),
        (Flags::UNDERLINE, flags::UNDERLINE),
        (Flags::DOUBLE_UNDERLINE, flags::DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, flags::UNDERCURL),
        (Flags::DOTTED_UNDERLINE, flags::UNDERLINE),
        (Flags::DASHED_UNDERLINE, flags::UNDERLINE),
        (Flags::INVERSE, flags::INVERSE),
        (Flags::HIDDEN, flags::HIDDEN),
        (Flags::STRIKEOUT, flags::STRIKE),
        (Flags::WIDE_CHAR, flags::WIDE),
        (Flags::WIDE_CHAR_SPACER, flags::WIDE_SPACER),
        (Flags::LEADING_WIDE_CHAR_SPACER, flags::WIDE_SPACER),
    ];
    for (a, b) in pairs {
        if f.contains(a) {
            out |= b;
        }
    }
    out
}

impl Vt for AlacrittyVt {
    fn feed(&mut self, bytes: &[u8], out: &mut Vec<VtEvent>) {
        let hist = self.term.grid().history_size() as i32;
        self.parser.advance(&mut self.term, bytes);
        if self.search.is_some() {
            self.refresh.pending_shift -= self.term.grid().history_size() as i32 - hist;
            self.refresh.stale = true;
        }
        let events = std::mem::take(&mut *self.events.0.lock().unwrap());
        for ev in events {
            match ev {
                Event::PtyWrite(s) => out.push(VtEvent::PtyWrite(s.into_bytes())),
                Event::Title(t) => out.push(VtEvent::Title(Some(t))),
                Event::ResetTitle => out.push(VtEvent::Title(None)),
                Event::Bell => out.push(VtEvent::Bell),
                Event::ClipboardStore(_, text) => out.push(VtEvent::ClipboardStore(text)),
                Event::ColorRequest(index, fmt) => out.push(VtEvent::PtyWrite(fmt(self.color_for(index)).into_bytes())),
                // Clipboard reads would leak the user's clipboard to the program
                Event::ClipboardLoad(..) => {}
                _ => {}
            }
        }
    }

    fn resize(&mut self, size: Size) {
        let dims = Dims { cols: size.cols.max(2) as usize, lines: size.rows.max(1) as usize };
        self.term.resize(dims);
        // A resize reflows the lines, so the old line numbers mean nothing
        if self.search.is_some() {
            self.refresh_search(0);
            self.reveal();
        }
    }

    fn size(&self) -> Size {
        Size::new(self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    fn line(&self, row: u16) -> Vec<Cell> {
        let r = self.row(row);
        let line = row as i32 - self.term.grid().display_offset() as i32;
        (0..self.term.columns())
            .map(|x| {
                let c = &r[Column(x)];
                let mut cell = Cell {
                    extra: zerowidth(c)
                        .map(|z| z.iter().filter(|c| !is_hidden_format(**c)).collect::<String>())
                        .filter(|e| !e.is_empty()),
                    link: c.hyperlink().map(|l| l.uri().to_owned()).filter(|u| is_safe_link(u)),
                    ..plain_cell(c)
                };
                cell.flags |= self.match_flags(line, x);
                cell
            })
            .collect()
    }

    fn line_hash(&self, row: u16) -> u64 {
        let r = self.row(row);
        let mut h = LineHasher::new();
        let line = row as i32 - self.term.grid().display_offset() as i32;
        for x in 0..self.term.columns() {
            let c = &r[Column(x)];
            let mut cell = plain_cell(c);
            cell.flags |= self.match_flags(line, x);
            // Most cells have no extra data, and the 2 lookups below cost more than the hash
            if c.extra.is_none() {
                h.cell(&cell, None, None);
                continue;
            }
            let link = c.hyperlink();
            let uri = link.as_ref().map(|l| l.uri()).filter(|u| is_safe_link(u));
            h.cell(&cell, zerowidth(c), uri);
        }
        h.finish()
    }

    fn cursor(&self) -> Cursor {
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let row = content.cursor.point.line.0 + offset;
        let (visible, shape) = match content.cursor.shape {
            ansi::CursorShape::Hidden => (false, CursorShape::Block),
            ansi::CursorShape::Beam => (true, CursorShape::Beam),
            ansi::CursorShape::Underline => (true, CursorShape::Underline),
            _ => (true, CursorShape::Block),
        };
        let in_view = row >= 0 && row < self.term.screen_lines() as i32;
        Cursor { row: row.max(0) as u16, col: content.cursor.point.column.0 as u16, visible: visible && in_view, shape }
    }

    fn modes(&self) -> Modes {
        let m = self.term.mode();
        Modes {
            app_cursor: m.contains(TermMode::APP_CURSOR),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus_events: m.contains(TermMode::FOCUS_IN_OUT),
            mouse_click: m.contains(TermMode::MOUSE_REPORT_CLICK),
            mouse_drag: m.contains(TermMode::MOUSE_DRAG),
            mouse_motion: m.contains(TermMode::MOUSE_MOTION),
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            alt_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            kitty_disambiguate: m.contains(TermMode::DISAMBIGUATE_ESC_CODES),
            kitty_all_as_esc: m.contains(TermMode::REPORT_ALL_KEYS_AS_ESC),
        }
    }

    fn scroll(&mut self, delta: i32) {
        self.term.scroll_display(Scroll::Delta(delta));
    }

    fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    fn display_offset(&self) -> u32 {
        self.term.grid().display_offset() as u32
    }

    fn set_outer_colors(&mut self, colors: OuterColors) {
        self.outer = colors;
    }

    fn search_set(&mut self, query: &str) {
        if query.is_empty() {
            self.search = None;
            return;
        }
        let mut s = Search::new(query);
        s.set_matches(search::find(self.term.grid(), query));
        s.step(false);
        self.search = Some(s);
        self.refresh = Refresh::default();
        self.reveal();
    }

    fn search_step(&mut self, forward: bool) {
        if self.refresh.stale {
            self.refresh_search(self.refresh.pending_shift);
        }
        if let Some(s) = &mut self.search {
            s.step(forward);
        }
        self.reveal();
    }

    fn search_end(&mut self) {
        self.search = None;
    }

    fn search_info(&self) -> Option<SearchInfo> {
        let s = self.search.as_ref()?;
        Some(SearchInfo { current: s.current.map_or(0, |i| i as u32 + 1), total: s.matches.len() as u32 })
    }

    fn search_tick(&mut self) -> bool {
        let r = &self.refresh;
        if self.search.is_none() || !r.stale || r.done.elapsed() < r.cost * REFRESH_WAIT {
            return false;
        }
        self.refresh_search(r.pending_shift);
        true
    }

    fn search_pending(&self) -> bool {
        self.search.is_some() && self.refresh.stale
    }
}

/// The fields of a cell without the zero-width chars and the link, which need an allocation
#[inline]
fn plain_cell(c: &TermCell) -> Cell {
    Cell {
        ch: if c.c == '\t' || is_hidden_format(c.c) { ' ' } else { c.c },
        extra: None,
        fg: map_color(c.fg),
        bg: map_color(c.bg),
        flags: map_flags(c.flags),
        link: None,
    }
}

/// Most combining marks of one cell that go to a client. A program can add millions
const MAX_EXTRA: usize = 8;

/// A linked cell has an empty list of zero-width chars, which is the same as none
#[inline]
fn zerowidth(c: &TermCell) -> Option<&[char]> {
    c.zerowidth().filter(|z| !z.is_empty()).map(|z| &z[..z.len().min(MAX_EXTRA)])
}

/// Cheap multiply-rotate hash, for change detection only. It has no key, so a program
/// that tries can make 2 different lines give the same hash, and the IDE keeps the old line
#[derive(Default)]
struct LineHasher(u64);

impl LineHasher {
    fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn word(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    /// 26 bits: a 2 bit kind and 24 bits of value
    fn color(c: Color) -> u64 {
        match c {
            Color::Default => 0,
            Color::Indexed(i) => 1 << 24 | i as u64,
            Color::Rgb(Rgb { r, g, b }) => 2 << 24 | (r as u64) << 16 | (g as u64) << 8 | b as u64,
        }
    }

    #[inline]
    fn cell(&mut self, c: &Cell, zerowidth: Option<&[char]>, link: Option<&str>) {
        // The presence bits come first, so an optional part cannot read as the start of the next cell
        let tags = (zerowidth.is_some() as u64) | (link.is_some() as u64) << 1;
        // A char has 21 bits; 2 words per cell keep the hash fast
        self.word(c.ch as u64 | (c.flags as u64) << 21 | tags << 37);
        self.word(Self::color(c.fg) | Self::color(c.bg) << 26);
        if let Some(z) = zerowidth {
            self.word(z.len() as u64);
            for &ch in z {
                self.word(ch as u64);
            }
        }
        if let Some(l) = link {
            self.word(l.len() as u64);
            for chunk in l.as_bytes().chunks(8) {
                let mut w = [0u8; 8];
                w[..chunk.len()].copy_from_slice(chunk);
                self.word(u64::from_le_bytes(w));
            }
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// Every cell of a run holds its own copy of the link, so a long link makes a big screen
const MAX_LINK: usize = 512;

/// A link from a program goes to the real terminal, so keep only plain web and mail links
fn is_safe_link(uri: &str) -> bool {
    let scheme_ok = ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| uri.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s)));
    scheme_ok && uri.len() <= MAX_LINK && uri.chars().all(|c| !c.is_control() && !c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vt() -> AlacrittyVt {
        AlacrittyVt::new(Size::new(20, 5), VtOptions { scrollback: 100, clipboard_write: false })
    }

    fn text(vt: &AlacrittyVt, row: u16) -> String {
        vt.line(row).iter().map(|c| c.ch).collect::<String>().trim_end().to_owned()
    }

    #[test]
    fn prints_and_keeps_palette_indexed() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"hi \x1b[31mred\x1b[0m\r\n\x1b[38;2;1;2;3mx", &mut ev);
        assert_eq!(text(&v, 0), "hi red");
        assert_eq!(v.line(0)[3].fg, Color::Indexed(1));
        assert_eq!(v.line(1)[0].fg, Color::Rgb(Rgb { r: 1, g: 2, b: 3 }));
        assert_eq!(v.line(0)[0].fg, Color::Default);
        assert_eq!(v.cursor().row, 1);
    }

    #[test]
    fn answers_bg_query_with_outer_color() {
        let mut v = vt();
        v.set_outer_colors(OuterColors { bg: Some(Rgb { r: 0x12, g: 0x34, b: 0x56 }), ..Default::default() });
        let mut ev = Vec::new();
        v.feed(b"\x1b]11;?\x07", &mut ev);
        let reply = ev.iter().find_map(|e| match e {
            VtEvent::PtyWrite(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        });
        assert!(reply.unwrap().contains("rgb:1212/3434/5656"));
    }

    #[test]
    fn links() {
        assert!(is_safe_link("https://example.com/a?b=1"));
        assert!(is_safe_link("MailTo:a@b.c"));
        assert!(!is_safe_link("file:///etc/passwd"));
        assert!(!is_safe_link("javascript:alert(1)"));
        assert!(!is_safe_link("https://x.com/\x1b]8;;"));
        // OSC 8 from a program lands on the cells, and unsafe links do not
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"\x1b]8;;https://example.com\x1b\\ab\x1b]8;;\x1b\\c \x1b]8;;file:///x\x07d\x1b]8;;\x07", &mut ev);
        let line = v.line(0);
        assert_eq!(line[0].link.as_deref(), Some("https://example.com"));
        assert_eq!(line[1].link.as_deref(), Some("https://example.com"));
        assert_eq!(line[2].link, None);
        assert_eq!(line[4].link, None);
    }

    #[test]
    fn clipboard_read_is_ignored_and_title_reported() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"\x1b]52;c;?\x07\x1b]0;hello\x07", &mut ev);
        assert_eq!(ev, vec![VtEvent::Title(Some("hello".into()))]);
    }

    #[test]
    fn kitty_mode_follows_program() {
        let mut v = vt();
        let mut ev = Vec::new();
        assert!(!v.modes().kitty_disambiguate);
        v.feed(b"\x1b[>1u", &mut ev);
        assert!(v.modes().kitty_disambiguate);
        v.feed(b"\x1b[<u", &mut ev);
        assert!(!v.modes().kitty_disambiguate);
    }

    #[test]
    fn scrollback() {
        let mut v = vt();
        let mut ev = Vec::new();
        for i in 0..10 {
            v.feed(format!("line{i}\r\n").as_bytes(), &mut ev);
        }
        v.scroll(3);
        assert_eq!(v.display_offset(), 3);
        assert_eq!(text(&v, 0), "line3");
        v.scroll_to_bottom();
        assert_eq!(v.display_offset(), 0);
    }

    #[test]
    fn line_hash_tracks_every_cell_field() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"abc\r\nabc\r\nabc\x1b[31m\r\n\x1b[1mabc\r\n\x1b[0mabe\r\n", &mut ev);
        let h: Vec<u64> = (0..5).map(|r| v.line_hash(r)).collect();
        assert_eq!(h[0], h[1]);
        assert_ne!(h[0], h[3]);
        assert_ne!(h[0], h[4]);
        let before = v.line_hash(0);
        v.feed(b"\x1b[1;1H\x1b[44mabc", &mut ev);
        assert_ne!(before, v.line_hash(0));
    }

    #[test]
    fn line_hash_tracks_combining_chars_and_safe_links() {
        let mut v = vt();
        let mut ev = Vec::new();
        let rows = concat!(
            "ab\r\n",
            "a\u{301}b\r\n",
            "\x1b]8;;https://a.example\x1b\\ab\x1b]8;;\x1b\\\r\n",
            "\x1b]8;;file:///etc\x1b\\ab\x1b]8;;\x1b\\\r\n",
        );
        v.feed(rows.as_bytes(), &mut ev);
        let h: Vec<u64> = (0..4).map(|r| v.line_hash(r)).collect();
        assert_ne!(h[0], h[1], "combining char");
        assert_ne!(h[0], h[2], "safe link");
        assert_eq!(v.line(0)[..3], v.line(3)[..3]);
        assert_eq!(h[0], h[3], "an unsafe link is not sent, so it must not change the hash");
        assert_eq!(v.line(2)[0].link.as_deref(), Some("https://a.example"));
        assert_eq!(v.line(3)[0].link, None);
    }

    fn marked(vt: &AlacrittyVt, row: u16) -> String {
        vt.line(row).iter().filter(|c| c.flags & flags::MATCH != 0).map(|c| c.ch).collect()
    }

    fn log(v: &mut AlacrittyVt, n: usize) {
        let mut ev = Vec::new();
        for i in 0..n {
            v.feed(format!("build step {i}\r\n").as_bytes(), &mut ev);
        }
    }

    /// Cost of one search refresh over a full scrollback; run with `--ignored --nocapture`
    #[test]
    #[ignore]
    fn search_cost_with_large_scrollback() {
        use std::time::Instant;
        let size = Size::new(120, 40);
        let opts = VtOptions { scrollback: 100_000, clipboard_write: false };
        let mut v = AlacrittyVt::new(size, opts);
        let mut ev = Vec::new();
        let mut chunk = String::new();
        for i in 0..110_000 {
            chunk.push_str(&format!("[{i:06}] compiling crate number {i} with some typical log output text\r\n"));
            if i % 1000 == 999 {
                v.feed(chunk.as_bytes(), &mut ev);
                chunk.clear();
            }
        }
        let hist = v.term.grid().history_size();
        for query in ["99", "compiling", "zzz"] {
            let t = Instant::now();
            v.search_set(query);
            let first = t.elapsed();
            let total = v.search_info().unwrap().total;
            let t = Instant::now();
            for i in 0..20 {
                v.feed(format!("new line {i}\r\n").as_bytes(), &mut ev);
            }
            let per = t.elapsed() / 20;
            println!("history {hist} query {query:?}: {total} matches, set {first:?}, feed with search {per:?}");
        }
        v.search_end();
        let t = Instant::now();
        for i in 0..20 {
            v.feed(format!("new line {i}\r\n").as_bytes(), &mut ev);
        }
        println!("feed without search {:?}", t.elapsed() / 20);
    }

    #[test]
    fn search_refresh_waits_for_a_tick() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 1");
        assert_eq!(v.search_info().unwrap().total, 11);
        let mut ev = Vec::new();
        v.feed(b"build step 100\r\n", &mut ev);
        assert!(v.search_pending());
        assert_eq!(v.search_info().unwrap().total, 11);
        // A slow last search delays the next one
        v.refresh.cost = Duration::from_secs(3600);
        assert!(!v.search_tick());
        assert!(v.search_pending());
        v.refresh.cost = Duration::ZERO;
        assert!(v.search_tick());
        assert!(!v.search_pending());
        assert_eq!(v.search_info().unwrap().total, 12);
    }

    #[test]
    fn search_step_uses_fresh_matches() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 1");
        let mut ev = Vec::new();
        v.feed(b"build step 100\r\n", &mut ev);
        v.search_step(true);
        assert!(!v.search_pending());
        assert_eq!(v.search_info().unwrap().total, 12);
    }

    #[test]
    fn search_finds_text_in_scrollback_and_scrolls() {
        let mut v = vt();
        log(&mut v, 60);
        assert_eq!(v.display_offset(), 0);
        v.search_set("step 7");
        let info = v.search_info().unwrap();
        assert_eq!(info.total, 1);
        assert_eq!(info.current, 1);
        assert!(v.display_offset() > 0);
        let shown = (0..5).map(|r| marked(&v, r)).collect::<String>();
        assert_eq!(shown, "step 7");
        assert!((0..5).any(|r| text(&v, r) == "build step 7"));
    }

    #[test]
    fn search_steps_and_wraps() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 1");
        // step 1, 10..19
        assert_eq!(v.search_info().unwrap().total, 11);
        assert_eq!(v.search_info().unwrap().current, 11);
        v.search_step(true);
        assert_eq!(v.search_info().unwrap().current, 1);
        v.search_step(false);
        assert_eq!(v.search_info().unwrap().current, 11);
        v.search_step(false);
        assert_eq!(v.search_info().unwrap().current, 10);
    }

    #[test]
    fn search_marks_the_current_match_only() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"ab ab\r\n", &mut ev);
        v.search_set("ab");
        let line = v.line(0);
        assert!(line[0].flags & flags::MATCH_CURRENT == 0);
        assert!(line[0].flags & flags::MATCH != 0);
        assert!(line[3].flags & flags::MATCH_CURRENT != 0);
        assert_eq!(line[2].flags & flags::MATCH, 0);
    }

    #[test]
    fn search_case_rules() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"Error error ERROR\r\n", &mut ev);
        v.search_set("error");
        assert_eq!(v.search_info().unwrap().total, 3);
        v.search_set("Error");
        assert_eq!(v.search_info().unwrap().total, 1);
    }

    #[test]
    fn search_empty_and_no_match() {
        let mut v = vt();
        log(&mut v, 3);
        v.search_set("");
        assert_eq!(v.search_info(), None);
        v.search_set("zzz");
        assert_eq!(v.search_info(), Some(SearchInfo { current: 0, total: 0 }));
        v.search_step(true);
        assert_eq!(v.search_info(), Some(SearchInfo { current: 0, total: 0 }));
        v.search_end();
        assert_eq!(v.search_info(), None);
    }

    #[test]
    fn search_wide_chars() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed("a\u{4e2d}\u{6587}b\r\n".as_bytes(), &mut ev);
        v.search_set("\u{6587}b");
        assert_eq!(v.search_info().unwrap().total, 1);
        let line = v.line(0);
        // Both cells of the wide char and the next char
        assert!(line[3].flags & flags::MATCH != 0 && line[4].flags & flags::MATCH != 0);
        assert_eq!(line[1].flags & flags::MATCH, 0);
        assert_eq!(line[2].flags & flags::MATCH, 0);
    }

    #[test]
    fn search_joins_wrapped_rows() {
        let mut v = vt();
        let mut ev = Vec::new();
        // 20 columns: the word crosses the row end
        v.feed(b"0123456789012345678ABCDEF\r\nABCDEF\r\n", &mut ev);
        v.search_set("8ABC");
        let info = v.search_info().unwrap();
        assert_eq!(info.total, 1);
        assert_eq!(marked(&v, 0), "8A");
        assert_eq!(marked(&v, 1), "BC");
    }

    #[test]
    fn search_does_not_cross_hard_line_breaks() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"abc\r\ndef\r\n", &mut ev);
        v.search_set("cd");
        assert_eq!(v.search_info().unwrap().total, 0);
    }

    #[test]
    fn search_follows_new_output() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 3");
        let before = v.search_info().unwrap().total;
        let mut ev = Vec::new();
        v.feed(b"step 3 again\r\n", &mut ev);
        v.search_tick();
        assert_eq!(v.search_info().unwrap().total, before + 1);
    }

    #[test]
    fn search_keeps_current_match_when_output_scrolls() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 12");
        v.search_step(true);
        let want = text(&v, (0..5).find(|&r| text(&v, r) == "build step 12").unwrap());
        let mut ev = Vec::new();
        v.feed(b"more\r\nmore\r\n", &mut ev);
        v.search_tick();
        let row = (0..5).find(|&r| v.line(r).iter().any(|c| c.flags & flags::MATCH_CURRENT != 0)).unwrap();
        assert_eq!(text(&v, row), want);
    }

    #[test]
    fn search_survives_resize() {
        let mut v = vt();
        log(&mut v, 30);
        v.search_set("step 2");
        v.resize(Size::new(8, 4));
        let info = v.search_info().unwrap();
        assert_eq!(info.total, 11);
        assert!(info.current >= 1);
        v.resize(Size::new(40, 10));
        assert_eq!(v.search_info().unwrap().total, 11);
    }

    #[test]
    fn search_on_alt_screen_sees_visible_rows_only() {
        let mut v = vt();
        log(&mut v, 30);
        let mut ev = Vec::new();
        v.feed(b"\x1b[?1049honly here", &mut ev);
        v.search_set("step");
        assert_eq!(v.search_info().unwrap().total, 0);
        v.search_set("only");
        assert_eq!(v.search_info().unwrap().total, 1);
    }

    #[test]
    fn search_flags_change_the_line_hash() {
        let mut v = vt();
        let mut ev = Vec::new();
        v.feed(b"abc\r\n", &mut ev);
        let before = v.line_hash(0);
        v.search_set("b");
        assert_ne!(before, v.line_hash(0));
        v.search_end();
        assert_eq!(before, v.line_hash(0));
    }
}
