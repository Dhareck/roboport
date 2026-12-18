//! The kitty graphics protocol for a pane
//!
//! The scanner takes the APC commands out of the output. A command can send an image, show it, or
//! delete it. A shown image is a block of placeholder cells that the emulator keeps like text, so
//! images scroll, clear and wrap with the text. See `roboport_proto::image`.
//!
//! Supported: direct transmission (`t=d`) of PNG, RGB and RGBA data, in chunks; transmit (`a=t`),
//! transmit and show (`a=T`), show (`a=p`), query (`a=q`) and delete (`a=d`, by `a`, `A`, `i`, `I`).
//! Not supported: files and shared memory, compression, animation, crops, unicode placeholders

use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use roboport_proto::image::{PLACEHOLDER, marks};
use roboport_proto::{ImageData, ImageFormat, ImagePlacement, Size};

/// Programs write the padding in different ways
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Bytes of one APC command that the scanner keeps; a longer one is dropped
const MAX_APC: usize = 24 * 1024 * 1024;
/// Bytes of pixel data in one image
const MAX_IMAGE: usize = 12 * 1024 * 1024;
/// Bytes of pixel data in a pane
const MAX_STORE: usize = 64 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 2048;
const MAX_PIXELS: u32 = 16384;
/// An image covers at most this many cells in one direction
const MAX_CELLS: u32 = 400;

#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    /// Bytes for the emulator
    Pass(Vec<u8>),
    /// The text of an APC command that starts with G, without the G
    Apc(Vec<u8>),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Esc,
    /// After ESC _, the next byte says what kind of command this is
    ApcStart,
    Apc,
    ApcEsc,
    /// An APC that is not for us, or too long
    Skip,
    SkipEsc,
}

#[derive(Default)]
pub struct ApcScanner {
    state: State,
    buf: Vec<u8>,
}

impl ApcScanner {
    /// No byte of a sequence is waiting, so output without ESC can skip the scanner
    pub fn idle(&self) -> bool {
        self.state == State::Ground
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Item> {
        let mut items = Vec::new();
        let mut pass = Vec::new();
        for &b in bytes {
            self.state = match self.state {
                State::Ground => {
                    if b == 0x1b {
                        State::Esc
                    } else {
                        pass.push(b);
                        State::Ground
                    }
                }
                State::Esc => match b {
                    b'_' => State::ApcStart,
                    0x1b => {
                        pass.push(0x1b);
                        State::Esc
                    }
                    _ => {
                        pass.extend([0x1b, b]);
                        State::Ground
                    }
                },
                State::ApcStart => {
                    if b == b'G' {
                        self.buf.clear();
                        State::Apc
                    } else if b == 0x1b {
                        State::SkipEsc
                    } else {
                        State::Skip
                    }
                }
                State::Apc => match b {
                    0x1b => State::ApcEsc,
                    // CAN and SUB end the sequence without a command
                    0x18 | 0x1a => State::Ground,
                    _ if self.buf.len() >= MAX_APC => State::Skip,
                    _ => {
                        self.buf.push(b);
                        State::Apc
                    }
                },
                State::ApcEsc => {
                    if b == b'\\' {
                        if !pass.is_empty() {
                            items.push(Item::Pass(std::mem::take(&mut pass)));
                        }
                        items.push(Item::Apc(std::mem::take(&mut self.buf)));
                        State::Ground
                    } else {
                        self.buf.clear();
                        State::Ground
                    }
                }
                State::Skip => match b {
                    0x1b => State::SkipEsc,
                    0x18 | 0x1a => State::Ground,
                    _ => State::Skip,
                },
                State::SkipEsc => {
                    if b == b'\\' {
                        State::Ground
                    } else {
                        State::Skip
                    }
                }
            };
            if self.state == State::Ground && self.buf.capacity() > MAX_IMAGE {
                self.buf = Vec::new();
            }
        }
        if !pass.is_empty() {
            items.push(Item::Pass(pass));
        }
        items
    }
}

/// The keys of one command
#[derive(Default, Clone)]
struct Control {
    action: u8,
    format: u32,
    medium: u8,
    compression: u8,
    width: u32,
    height: u32,
    id: u32,
    number: u32,
    place: u32,
    more: bool,
    quiet: u32,
    cols: u32,
    rows: u32,
    no_move: bool,
    delete: u8,
    unicode: bool,
    z: i32,
}

impl Control {
    fn parse(text: &str) -> Self {
        let mut c = Control { format: 32, medium: b'd', ..Default::default() };
        for pair in text.split(',') {
            let Some((k, v)) = pair.split_once('=') else { continue };
            let num = v.parse::<u32>().unwrap_or(0);
            let ch = v.bytes().next().unwrap_or(0);
            match k {
                "a" => c.action = ch,
                "f" => c.format = num,
                "t" => c.medium = ch,
                "o" => c.compression = ch,
                "s" => c.width = num,
                "v" => c.height = num,
                "i" => c.id = num,
                "I" => c.number = num,
                "p" => c.place = num,
                "m" => c.more = num == 1,
                "q" => c.quiet = num,
                "c" => c.cols = num,
                "r" => c.rows = num,
                "C" => c.no_move = num == 1,
                "d" => c.delete = ch,
                "U" => c.unicode = num == 1,
                "z" => c.z = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        if c.action == 0 {
            c.action = b't';
        }
        c
    }
}

/// An image that waits for more chunks
struct Pending {
    ctl: Control,
    data: Vec<u8>,
}

struct Stored {
    /// The id that the program gave, 0 if none
    program_id: u32,
    number: u32,
    data: ImageData,
}

struct Placed {
    info: ImagePlacement,
    program_id: u32,
    place: u32,
}

/// What a command did to the pane
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Bytes that the emulator must read to show an image
    pub text: Vec<u8>,
    /// Reply for the program
    pub reply: Vec<u8>,
}

static NEXT_IMAGE: AtomicU32 = AtomicU32::new(1);
static NEXT_PLACEMENT: AtomicU32 = AtomicU32::new(1);

fn next_placement_id() -> u32 {
    loop {
        let id = NEXT_PLACEMENT.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff;
        if id != 0 {
            return id;
        }
    }
}

/// Images and placements of a pane
#[derive(Default)]
pub struct Images {
    scanner: ApcScanner,
    pending: Option<Pending>,
    images: Vec<Stored>,
    placed: Vec<Placed>,
    bytes: usize,
    /// Changes when the images or the placements change
    version: u64,
    /// Pixels per cell of the real terminal; None: images are off
    cell: Option<(u16, u16)>,
}

impl Images {
    pub fn set_cell_size(&mut self, cell: Option<(u16, u16)>) {
        self.cell = cell.filter(|c| c.0 > 0 && c.1 > 0);
    }

    /// Floating placements belong to one screen, so they end when the screen changes
    pub fn clear_floating(&mut self) {
        let before = self.placed.len();
        self.placed.retain(|p| p.info.at.is_none());
        if self.placed.len() != before {
            self.version += 1;
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn placements(&self) -> Vec<ImagePlacement> {
        self.placed.iter().map(|p| p.info).collect()
    }

    pub fn image_ids(&self) -> Vec<u32> {
        self.images.iter().map(|i| i.data.id).collect()
    }

    pub fn image(&self, id: u32) -> Option<&ImageData> {
        self.images.iter().find(|i| i.data.id == id).map(|i| &i.data)
    }

    pub fn scanner(&mut self) -> &mut ApcScanner {
        &mut self.scanner
    }

    /// Handle one command. `cursor` is the (row, col) of the cursor in the screen
    pub fn command(&mut self, apc: &[u8], size: Size, cursor: (u16, u16)) -> Outcome {
        // Without a real terminal that draws images, the program must see no support at all
        let Some(cell) = self.cell else { return Outcome::default() };
        let text = String::from_utf8_lossy(apc);
        let (control, payload) = text.split_once(';').unwrap_or((&text, ""));
        let ctl = Control::parse(control);
        let chunk = match LENIENT.decode(payload.as_bytes()) {
            Ok(c) => c,
            Err(_) => return self.fail(&ctl, "EINVAL:bad base64 data"),
        };
        if let Some(mut p) = self.pending.take() {
            if p.data.len() + chunk.len() > MAX_IMAGE {
                return self.fail(&p.ctl, "EINVAL:image is too big");
            }
            p.data.extend(chunk);
            if ctl.more {
                self.pending = Some(p);
                return Outcome::default();
            }
            let Pending { ctl: first, data } = p;
            return self.finish(first, data, size, cursor, cell);
        }
        // An action that needs no pixels
        match ctl.action {
            b'd' => return self.delete(&ctl),
            b'p' => return self.show(&ctl, size, cursor, cell),
            b't' | b'T' | b'q' => {}
            _ => return self.fail(&ctl, "EINVAL:unknown action"),
        }
        if chunk.len() > MAX_IMAGE {
            return self.fail(&ctl, "EINVAL:image is too big");
        }
        if ctl.more {
            self.pending = Some(Pending { ctl, data: chunk });
            return Outcome::default();
        }
        self.finish(ctl, chunk, size, cursor, cell)
    }

    fn finish(&mut self, ctl: Control, data: Vec<u8>, size: Size, cursor: (u16, u16), cell: (u16, u16)) -> Outcome {
        if ctl.medium != b'd' {
            return self.fail(&ctl, "EINVAL:only direct transmission is supported");
        }
        if ctl.compression != 0 {
            return self.fail(&ctl, "EINVAL:compression is not supported");
        }
        if ctl.unicode {
            return self.fail(&ctl, "EINVAL:unicode placeholders are not supported");
        }
        let (format, width, height) = match ctl.format {
            100 => match png_size(&data) {
                Some((w, h)) => (ImageFormat::Png, w, h),
                None => return self.fail(&ctl, "EBADPNG:not a PNG file"),
            },
            24 | 32 => {
                let bpp = if ctl.format == 24 { 3 } else { 4 };
                let ok = ctl.width > 0
                    && ctl.height > 0
                    && ctl.width <= MAX_PIXELS
                    && ctl.height <= MAX_PIXELS
                    && data.len() as u64 == ctl.width as u64 * ctl.height as u64 * bpp;
                if !ok {
                    return self.fail(&ctl, "EINVAL:the data does not fit the size");
                }
                (if bpp == 3 { ImageFormat::Rgb } else { ImageFormat::Rgba }, ctl.width, ctl.height)
            }
            _ => return self.fail(&ctl, "EINVAL:unknown format"),
        };
        if ctl.action == b'q' {
            return self.ok(&ctl);
        }
        let id = NEXT_IMAGE.fetch_add(1, Ordering::Relaxed);
        let stored =
            Stored { program_id: ctl.id, number: ctl.number, data: ImageData { id, format, width, height, data } };
        self.add(stored);
        let mut out = Outcome::default();
        if ctl.action == b'T' {
            out = self.place(id, &ctl, size, cursor, cell);
        }
        out.reply.extend(self.ok(&ctl).reply);
        out
    }

    fn add(&mut self, stored: Stored) {
        // A new image with the same id replaces the old one
        if stored.program_id != 0 {
            let old: Vec<u32> =
                self.images.iter().filter(|i| i.program_id == stored.program_id).map(|i| i.data.id).collect();
            old.into_iter().for_each(|id| self.remove_image(id));
        }
        self.bytes += stored.data.data.len();
        self.images.push(stored);
        self.version += 1;
        while (self.bytes > MAX_STORE || self.placed.len() > MAX_PLACEMENTS) && self.images.len() > 1 {
            let oldest = self.images[0].data.id;
            self.remove_image(oldest);
        }
    }

    fn remove_image(&mut self, id: u32) {
        if let Some(i) = self.images.iter().position(|i| i.data.id == id) {
            self.bytes -= self.images.remove(i).data.data.len();
            self.placed.retain(|p| p.info.image != id);
            self.version += 1;
        }
    }

    fn find(&self, ctl: &Control) -> Option<u32> {
        self.images
            .iter()
            .rev()
            .find(|i| if ctl.id != 0 { i.program_id == ctl.id } else { ctl.number != 0 && i.number == ctl.number })
            .map(|i| i.data.id)
    }

    fn show(&mut self, ctl: &Control, size: Size, cursor: (u16, u16), cell: (u16, u16)) -> Outcome {
        if ctl.unicode {
            return self.fail(ctl, "EINVAL:unicode placeholders are not supported");
        }
        match self.find(ctl) {
            Some(id) => {
                let mut out = self.place(id, ctl, size, cursor, cell);
                out.reply.extend(self.ok(ctl).reply);
                out
            }
            None => self.fail(ctl, "ENOENT:no such image"),
        }
    }

    /// Make a placement and the text that shows it
    fn place(&mut self, image: u32, ctl: &Control, size: Size, cursor: (u16, u16), cell: (u16, u16)) -> Outcome {
        let Some(img) = self.image(image) else { return Outcome::default() };
        let (cols, rows) = fit(img.width, img.height, ctl.cols, ctl.rows, cell, size);
        let program_id = ctl.id;
        if ctl.place != 0 {
            self.placed.retain(|p| !(p.program_id == program_id && p.place == ctl.place));
        }
        // A placement that does not move the cursor floats over the text: it must not change cells
        let at = ctl.no_move.then(|| (cursor.0.min(size.rows.max(1) - 1), cursor.1.min(size.cols.max(1) - 1)));
        let info = ImagePlacement {
            id: next_placement_id(),
            image,
            cols,
            rows,
            at,
            z: ctl.z,
            given: u8::from(ctl.cols > 0) | u8::from(ctl.rows > 0) << 1,
        };
        self.placed.push(Placed { info, program_id, place: ctl.place });
        if self.placed.len() > MAX_PLACEMENTS {
            self.placed.remove(0);
        }
        self.version += 1;
        let text = if at.is_some() { Vec::new() } else { placeholder_text(&info, size, cursor) };
        Outcome { text, reply: Vec::new() }
    }

    fn delete(&mut self, ctl: &Control) -> Outcome {
        let free = ctl.delete.is_ascii_uppercase();
        match ctl.delete.to_ascii_lowercase() {
            0 | b'a' => {
                self.placed.clear();
                if free {
                    let ids: Vec<u32> = self.image_ids();
                    ids.into_iter().for_each(|id| self.remove_image(id));
                }
            }
            b'i' => {
                if let Some(image) = self.find(ctl) {
                    if free {
                        self.remove_image(image);
                    } else {
                        let place = ctl.place;
                        self.placed.retain(|p| !(p.info.image == image && (place == 0 || p.place == place)));
                    }
                }
            }
            _ => {}
        }
        self.version += 1;
        Outcome::default()
    }

    fn ok(&self, ctl: &Control) -> Outcome {
        if ctl.quiet >= 1 {
            return Outcome::default();
        }
        reply(ctl, "OK")
    }

    fn fail(&mut self, ctl: &Control, msg: &str) -> Outcome {
        self.pending = None;
        if ctl.quiet >= 2 {
            return Outcome::default();
        }
        reply(ctl, msg)
    }
}

/// A program that gives no id gets no reply
fn reply(ctl: &Control, msg: &str) -> Outcome {
    if ctl.id == 0 && ctl.number == 0 {
        return Outcome::default();
    }
    let mut keys = String::new();
    if ctl.id != 0 {
        keys.push_str(&format!("i={}", ctl.id));
    }
    if ctl.number != 0 {
        keys.push_str(&format!("{}I={}", if keys.is_empty() { "" } else { "," }, ctl.number));
    }
    if ctl.place != 0 {
        keys.push_str(&format!(",p={}", ctl.place));
    }
    Outcome { text: Vec::new(), reply: format!("\x1b_G{keys};{msg}\x1b\\").into_bytes() }
}

/// Width and height of a PNG file, from its header
fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(data[20..24].try_into().ok()?);
    (w > 0 && h > 0 && w <= MAX_PIXELS && h <= MAX_PIXELS).then_some((w, h))
}

/// Size of a placement in cells. An unset side keeps the aspect ratio, and no side is unset
/// when the program gives none. An image taller than the pane shrinks to the pane
fn fit(w: u32, h: u32, cols: u32, rows: u32, cell: (u16, u16), size: Size) -> (u16, u16) {
    let (cw, ch) = (cell.0 as f64, cell.1 as f64);
    let (w, h) = (w as f64, h as f64);
    let (mut c, mut r) = match (cols, rows) {
        (0, 0) => ((w / cw).ceil(), (h / ch).ceil()),
        (c, 0) => (c as f64, (h * (c as f64 * cw / w) / ch).ceil()),
        (0, r) => ((w * (r as f64 * ch / h) / cw).ceil(), r as f64),
        (c, r) => (c as f64, r as f64),
    };
    c = c.clamp(1.0, MAX_CELLS as f64);
    r = r.clamp(1.0, MAX_CELLS as f64);
    let screen = size.rows.max(1) as f64;
    if r > screen {
        c = (c * screen / r).floor().max(1.0);
        r = screen;
    }
    (c as u16, r as u16)
}

/// The bytes that fill the cells of a placement. The cursor moves to the end of the image,
/// and the screen scrolls when the image does not fit below the cursor
fn placeholder_text(p: &ImagePlacement, size: Size, cursor: (u16, u16)) -> Vec<u8> {
    let (screen_rows, screen_cols) = (size.rows.max(1), size.cols.max(1));
    let (mut top, col) = (cursor.0.min(screen_rows - 1), cursor.1.min(screen_cols - 1));
    let mut out = String::from("\x1b7");
    {
        let over = (top + p.rows).saturating_sub(screen_rows);
        if over > 0 {
            out.push_str(&format!("\x1b[{screen_rows};1H"));
            out.push_str(&"\n".repeat(over as usize));
            top -= over;
        }
    }
    let visible_cols = p.cols.min(screen_cols - col);
    let (r, g, b) = ((p.id >> 16) & 0xff, (p.id >> 8) & 0xff, p.id & 0xff);
    for row in 0..p.rows {
        let y = top + row;
        if y >= screen_rows {
            break;
        }
        out.push_str(&format!("\x1b[{};{}H\x1b[0;38;2;{r};{g};{b}m", y + 1, col + 1));
        for c in 0..visible_cols {
            out.push(PLACEHOLDER);
            out.push_str(&marks(row, c));
        }
    }
    out.push_str("\x1b8");
    let end = (col + p.cols).min(screen_cols - 1);
    out.push_str(&format!("\x1b[{};{}H", top + p.rows, end + 1));
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut d = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        d.extend(w.to_be_bytes());
        d.extend(h.to_be_bytes());
        d.extend([8, 6, 0, 0, 0]);
        d
    }

    fn images() -> Images {
        let mut i = Images::default();
        i.set_cell_size(Some((10, 20)));
        i
    }

    fn cmd(i: &mut Images, control: &str, data: &[u8]) -> Outcome {
        let apc = format!("{control};{}", STANDARD.encode(data));
        i.command(apc.as_bytes(), Size::new(80, 24), (2, 3))
    }

    #[test]
    fn scanner_splits_commands() {
        let mut s = ApcScanner::default();
        let items = s.feed(b"ab\x1b_Ga=q,i=1;AAAA\x1b\\cd\x1b[0m");
        assert_eq!(
            items,
            vec![Item::Pass(b"ab".to_vec()), Item::Apc(b"a=q,i=1;AAAA".to_vec()), Item::Pass(b"cd\x1b[0m".to_vec())]
        );
        assert!(s.idle());
    }

    #[test]
    fn scanner_keeps_state_between_reads() {
        let mut s = ApcScanner::default();
        let mut items = Vec::new();
        for b in b"x\x1b_Gi=2;QQ\x1b\\y\x1b]0;t\x07" {
            items.extend(s.feed(&[*b]));
        }
        let pass: Vec<u8> =
            items.iter().filter_map(|i| if let Item::Pass(p) = i { Some(p.clone()) } else { None }).flatten().collect();
        assert_eq!(pass, b"xy\x1b]0;t\x07");
        assert!(items.contains(&Item::Apc(b"i=2;QQ".to_vec())));
    }

    #[test]
    fn scanner_drops_other_apc_and_cancelled() {
        let mut s = ApcScanner::default();
        let pass: Vec<u8> = s
            .feed(b"a\x1b_Xjunk\x1b\\b")
            .into_iter()
            .filter_map(|i| if let Item::Pass(p) = i { Some(p) } else { None })
            .flatten()
            .collect();
        assert_eq!(pass, b"ab");
        assert_eq!(s.feed(b"\x1b_Gi=1\x18z"), vec![Item::Pass(b"z".to_vec())]);
    }

    #[test]
    fn off_without_a_cell_size() {
        let mut i = Images::default();
        assert_eq!(cmd(&mut i, "a=q,i=31,f=100", &png(1, 1)), Outcome::default());
    }

    #[test]
    fn query_replies_and_stores_nothing() {
        let mut i = images();
        let out = cmd(&mut i, "a=q,i=31,f=100", &png(4, 4));
        assert_eq!(out.reply, b"\x1b_Gi=31;OK\x1b\\");
        assert!(i.placements().is_empty() && i.image_ids().is_empty());
    }

    #[test]
    fn transmit_and_display_fills_cells() {
        let mut i = images();
        // 30 x 40 pixels: 3 columns and 2 rows
        let out = cmd(&mut i, "a=T,i=5,f=100", &png(30, 40));
        assert_eq!(out.reply, b"\x1b_Gi=5;OK\x1b\\");
        let p = i.placements();
        assert_eq!((p.len(), p[0].cols, p[0].rows), (1, 3, 2));
        let text = String::from_utf8(out.text).unwrap();
        assert_eq!(text.matches(PLACEHOLDER).count(), 6);
        // The cursor ends on the last row, after the image: row 2 + 2 (1-based 4), column 3 + 3 (1-based 7)
        assert!(text.ends_with("\x1b8\x1b[4;7H"), "{text:?}");
    }

    #[test]
    fn a_placement_that_keeps_the_cursor_floats_and_changes_no_cell() {
        let mut i = images();
        cmd(&mut i, "a=t,i=7,f=100,q=2", &png(10, 20));
        let out = cmd(&mut i, "a=p,i=7,p=3,C=1,z=5,c=4,r=2", b"");
        assert!(out.text.is_empty());
        let p = i.placements()[0];
        assert_eq!((p.at, p.z, p.cols, p.rows), (Some((2, 3)), 5, 4, 2));
        // The same placement id moves it
        i.command(b"a=p,i=7,p=3,C=1", Size::new(80, 24), (9, 9));
        assert_eq!(i.placements().len(), 1);
        assert_eq!(i.placements()[0].at, Some((9, 9)));
        i.clear_floating();
        assert!(i.placements().is_empty());
    }

    #[test]
    fn quiet_and_errors() {
        let mut i = images();
        assert!(cmd(&mut i, "a=t,i=1,f=100,q=1", &png(1, 1)).reply.is_empty());
        let bad = cmd(&mut i, "a=t,i=2,f=100", b"nope");
        assert!(String::from_utf8_lossy(&bad.reply).starts_with("\x1b_Gi=2;EBADPNG"));
        assert!(cmd(&mut i, "a=t,i=2,f=100,q=2", b"nope").reply.is_empty());
        // No id, no reply
        assert!(cmd(&mut i, "a=t,f=100", b"nope").reply.is_empty());
        let file = cmd(&mut i, "a=t,i=3,f=100,t=f", &png(1, 1));
        assert!(String::from_utf8_lossy(&file.reply).contains("EINVAL"));
    }

    #[test]
    fn raw_pixels_need_the_right_size() {
        let mut i = images();
        assert!(cmd(&mut i, "a=t,i=1,f=24,s=2,v=2", &[0; 12]).reply.ends_with(b"OK\x1b\\"));
        assert!(String::from_utf8_lossy(&cmd(&mut i, "a=t,i=1,f=32,s=2,v=2", &[0; 12]).reply).contains("EINVAL"));
    }

    #[test]
    fn chunks_join() {
        let mut i = images();
        let data = png(10, 20);
        let (a, b) = data.split_at(12);
        let first = format!("a=t,i=9,f=100,m=1;{}", STANDARD.encode(a));
        let last = format!("m=0;{}", STANDARD.encode(b));
        assert_eq!(i.command(first.as_bytes(), Size::new(80, 24), (0, 0)), Outcome::default());
        let out = i.command(last.as_bytes(), Size::new(80, 24), (0, 0));
        assert_eq!(out.reply, b"\x1b_Gi=9;OK\x1b\\");
        assert_eq!(i.image_ids().len(), 1);
    }

    #[test]
    fn show_again_and_delete() {
        let mut i = images();
        cmd(&mut i, "a=t,i=7,f=100,q=2", &png(10, 20));
        assert!(i.placements().is_empty());
        let out = cmd(&mut i, "a=p,i=7,c=4", b"");
        assert_eq!(out.reply, b"\x1b_Gi=7;OK\x1b\\");
        cmd(&mut i, "a=p,i=7,p=1", b"");
        assert_eq!(i.placements().len(), 2);
        // The same placement id replaces the old placement
        cmd(&mut i, "a=p,i=7,p=1", b"");
        assert_eq!(i.placements().len(), 2);
        assert!(String::from_utf8_lossy(&cmd(&mut i, "a=p,i=8", b"").reply).contains("ENOENT"));
        cmd(&mut i, "a=d,d=i,i=7", b"");
        assert!(i.placements().is_empty());
        assert_eq!(i.image_ids().len(), 1);
        cmd(&mut i, "a=d,d=I,i=7", b"");
        assert!(i.image_ids().is_empty());
    }

    #[test]
    fn same_id_replaces_image() {
        let mut i = images();
        cmd(&mut i, "a=T,i=1,f=100,q=2", &png(10, 20));
        cmd(&mut i, "a=t,i=1,f=100,q=2", &png(10, 20));
        assert_eq!(i.image_ids().len(), 1);
        assert!(i.placements().is_empty());
    }

    #[test]
    fn old_images_leave_when_the_store_is_full() {
        let mut i = images();
        let big = vec![0u8; 8 * 1024 * 1024];
        for n in 0..10 {
            cmd(&mut i, &format!("a=t,i={},f=24,s=2048,v=1365,q=2", n + 1), &big[..2048 * 1365 * 3]);
        }
        assert!(i.image_ids().len() < 10);
    }

    #[test]
    fn fit_keeps_the_aspect_and_the_pane() {
        let size = Size::new(80, 24);
        assert_eq!(fit(100, 100, 0, 0, (10, 20), size), (10, 5));
        assert_eq!(fit(100, 100, 20, 0, (10, 20), size), (20, 10));
        assert_eq!(fit(100, 100, 0, 5, (10, 20), size), (10, 5));
        assert_eq!(fit(100, 100, 7, 3, (10, 20), size), (7, 3));
        // 100 rows would not fit in 24
        assert_eq!(fit(100, 1000, 0, 0, (10, 10), size), (2, 24));
    }

    #[test]
    fn text_scrolls_for_a_tall_image() {
        let p = ImagePlacement { id: 0x0001_0203, image: 1, cols: 2, rows: 4, at: None, z: 0, given: 0 };
        let text = String::from_utf8(placeholder_text(&p, Size::new(10, 5), (3, 0))).unwrap();
        // 2 rows of scroll first
        assert!(text.contains("\x1b[5;1H\n\n"), "{text:?}");
        assert!(text.contains("38;2;1;2;3m"));
        assert!(text.ends_with("\x1b[5;3H"));
    }
}
