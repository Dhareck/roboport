//! Draws images of the kitty graphics protocol over the placeholder cells of the panes
//!
//! The runner sends the image pixels once, and a list of placements for each pane. A placement is a
//! block of placeholder cells in the screen of the pane, see `roboport_proto::image`.
//! After each frame, this module finds the placeholders that are on screen and asks the real
//! terminal to show the part of the image that belongs to each block. A block that moved or went
//! away is deleted. The images are under the text (negative z) and under cell backgrounds,
//! so a popup that has a background covers them

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ratatui::layout::Rect;
use roboport_proto::image::{PLACEHOLDER, read_marks};
use roboport_proto::{Color, ImageData, ImageFormat, ImagePlacement, PaneId};

use crate::screen::PaneScreen;

/// Below the cell backgrounds (-1073741824 is the limit) and below the text
const Z_INDEX: i32 = -1_073_741_825;
/// Raw bytes in one chunk of a transmission; its base64 text has 4096 bytes
const CHUNK: usize = 3072;

/// A block of cells that shows a part of an image
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spot {
    pub placement: u32,
    pub image: u32,
    /// Place on the screen of the client
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Cell of the image that is at the top left of the block
    pub col: u16,
    pub row: u16,
    /// Size of the whole placement
    pub cols: u16,
    pub rows: u16,
    pub z: i32,
    pub given: u8,
}

#[derive(Default)]
pub struct Images {
    /// Pixel size of the images that the real terminal has
    sizes: HashMap<u32, (u32, u32)>,
    placements: HashMap<u32, ImagePlacement>,
    /// The pane of each placement
    owner: HashMap<u32, PaneId>,
    by_pane: HashMap<PaneId, Vec<u32>>,
    /// What the real terminal shows now, with the id of each placement there
    shown: HashMap<Spot, u32>,
    next: u32,
    out: Vec<u8>,
}

fn apc(keys: &str, payload: &str) -> String {
    format!("\x1b_G{keys};{payload}\x1b\\")
}

impl Images {
    /// Anything to draw or to free
    pub fn active(&self) -> bool {
        !self.sizes.is_empty() || !self.shown.is_empty() || !self.out.is_empty()
    }

    pub fn on_data(&mut self, img: &ImageData) {
        if self.sizes.contains_key(&img.id) {
            return;
        }
        let format = match img.format {
            ImageFormat::Png => "f=100".to_owned(),
            ImageFormat::Rgb => format!("f=24,s={},v={}", img.width, img.height),
            ImageFormat::Rgba => format!("f=32,s={},v={}", img.width, img.height),
        };
        let mut chunks = img.data.chunks(CHUNK).peekable();
        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            let keys = if first { format!("a=t,i={},{format},q=2,m={more}", img.id) } else { format!("m={more},q=2") };
            self.out.extend(apc(&keys, &STANDARD.encode(chunk)).into_bytes());
            first = false;
        }
        self.sizes.insert(img.id, (img.width, img.height));
    }

    pub fn on_placements(&mut self, pane: PaneId, list: Vec<ImagePlacement>) {
        for id in self.by_pane.remove(&pane).unwrap_or_default() {
            self.placements.remove(&id);
            self.owner.remove(&id);
        }
        if list.is_empty() {
            return;
        }
        self.owner.extend(list.iter().map(|p| (p.id, pane)));
        self.by_pane.insert(pane, list.iter().map(|p| p.id).collect());
        self.placements.extend(list.into_iter().map(|p| (p.id, p)));
    }

    pub fn on_drop(&mut self, ids: &[u32]) {
        for id in ids {
            self.sizes.remove(id);
            // This also deletes the placements of the image in the real terminal
            self.out.extend(apc(&format!("a=d,d=I,i={id},q=2"), "").into_bytes());
        }
        let gone: HashSet<u32> = ids.iter().copied().collect();
        self.shown.retain(|s, _| !gone.contains(&s.image));
        self.placements.retain(|_, p| !gone.contains(&p.image));
        self.owner.retain(|id, _| self.placements.contains_key(id));
    }

    /// Forget what the real terminal shows, for a time when it lost the placements
    pub fn reset(&mut self) {
        self.shown.clear();
        self.out.extend(apc("a=d,d=a,q=2", "").into_bytes());
    }

    /// Delete all images in the real terminal
    pub fn clear_all() -> Vec<u8> {
        apc("a=d,d=A,q=2", "").into_bytes()
    }

    /// Blocks of cells of the panes that show an image
    pub fn spots(&self, screens: &HashMap<PaneId, PaneScreen>, panes: &[(PaneId, Rect)]) -> Vec<Spot> {
        let mut spots: Vec<Spot> = Vec::new();
        for (id, rect) in panes {
            let Some(screen) = screens.get(id) else { continue };
            // Floating placements are not under the cells that they cover
            if screen.display_offset == 0 {
                for p in self.by_pane.get(id).into_iter().flatten().filter_map(|i| self.placements.get(i)) {
                    let Some((row, col)) = p.at else { continue };
                    if !self.sizes.contains_key(&p.image) || row >= rect.height || col >= rect.width {
                        continue;
                    }
                    spots.push(Spot {
                        placement: p.id,
                        image: p.image,
                        x: rect.x + col,
                        y: rect.y + row,
                        w: p.cols.min(rect.width - col),
                        h: p.rows.min(rect.height - row),
                        col: 0,
                        row: 0,
                        cols: p.cols,
                        rows: p.rows,
                        z: p.z,
                        given: p.given,
                    });
                }
            }
            let first = spots.len();
            for (row, line) in screen.lines.iter().enumerate().take(rect.height as usize) {
                let y = rect.y + row as u16;
                let mut run: Option<Spot> = None;
                for (col, cell) in line.iter().enumerate().take(rect.width as usize) {
                    let spot = self.cell_spot(*id, cell, rect.x + col as u16, y);
                    run = match (run, spot) {
                        (Some(mut r), Some(s))
                            if r.placement == s.placement && r.row == s.row && r.col + r.w == s.col =>
                        {
                            r.w += 1;
                            Some(r)
                        }
                        (Some(r), s) => {
                            push_spot(&mut spots, first, r);
                            s
                        }
                        (None, s) => s,
                    };
                }
                if let Some(r) = run {
                    push_spot(&mut spots, first, r);
                }
            }
        }
        spots
    }

    /// A program can print any placeholder, so a cell shows only a placement of its own pane
    fn cell_spot(&self, pane: PaneId, cell: &roboport_proto::Cell, x: u16, y: u16) -> Option<Spot> {
        if cell.ch != PLACEHOLDER {
            return None;
        }
        let Color::Rgb(c) = cell.fg else { return None };
        let id = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
        let p = self.placements.get(&id).filter(|_| self.owner.get(&id) == Some(&pane))?;
        if !self.sizes.contains_key(&p.image) {
            return None;
        }
        let (row, col) = read_marks(cell.extra.as_deref()?)?;
        (row < p.rows && col < p.cols).then_some(Spot {
            placement: id,
            image: p.image,
            x,
            y,
            w: 1,
            h: 1,
            col,
            row,
            cols: p.cols,
            rows: p.rows,
            z: Z_INDEX,
            given: p.given,
        })
    }

    /// Bytes for the real terminal that make it show `spots`, after what it shows now
    pub fn sync(&mut self, spots: Vec<Spot>) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.out);
        let want: HashSet<Spot> = spots.iter().copied().collect();
        let old: Vec<Spot> = self.shown.keys().filter(|s| !want.contains(s)).copied().collect();
        for s in old {
            if let Some(p) = self.shown.remove(&s) {
                out.extend(apc(&format!("a=d,d=i,i={},p={p},q=2", s.image), "").into_bytes());
            }
        }
        let mut place = String::new();
        for s in spots {
            if self.shown.contains_key(&s) {
                continue;
            }
            let Some(&(w, h)) = self.sizes.get(&s.image) else { continue };
            self.next += 1;
            let p = self.next;
            self.shown.insert(s, p);
            // Pixels of the block, from the cell edges
            let px = |a: u16, n: u16, total: u16, size: u32| {
                let from = a as u64 * size as u64 / total as u64;
                let to = (a + n) as u64 * size as u64 / total as u64;
                (from, (to - from).max(1))
            };
            let (sx, sw) = px(s.col, s.w, s.cols, w);
            let (sy, sh) = px(s.row, s.h, s.rows, h);
            place.push_str(&format!("\x1b[{};{}H", s.y + 1, s.x + 1));
            // A whole image with a size that the program left out: the terminal finds that size
            let whole = s.col == 0 && s.row == 0 && s.w == s.cols && s.h == s.rows;
            let mut size = String::new();
            if !whole || s.given & 1 != 0 {
                size.push_str(&format!(",c={}", s.w));
            }
            if !whole || s.given & 2 != 0 {
                size.push_str(&format!(",r={}", s.h));
            }
            place.push_str(&apc(
                &format!("a=p,i={},p={p},x={sx},y={sy},w={sw},h={sh}{size},C=1,z={},q=2", s.image, s.z),
                "",
            ));
        }
        if !place.is_empty() {
            // Save and restore the cursor, as the image commands start at the cursor
            out.extend(b"\x1b7");
            out.extend(place.into_bytes());
            out.extend(b"\x1b8");
        }
        out
    }
}

/// Add a block to the list, or make an earlier block of the same pane taller
fn push_spot(spots: &mut Vec<Spot>, first: usize, s: Spot) {
    if let Some(above) = spots[first..].iter_mut().rev().find(|a| a.y + a.h == s.y)
        && above.placement == s.placement
        && above.x == s.x
        && above.w == s.w
        && above.col == s.col
        && above.row + above.h == s.row
    {
        above.h += 1;
        return;
    }
    spots.push(s);
}

#[cfg(test)]
mod tests {
    use roboport_proto::image::marks;
    use roboport_proto::{Cell, Rgb};

    use super::*;

    fn cell(id: u32, row: u16, col: u16) -> Cell {
        Cell {
            ch: PLACEHOLDER,
            extra: Some(marks(row, col)),
            fg: Color::Rgb(Rgb { r: (id >> 16) as u8, g: (id >> 8) as u8, b: id as u8 }),
            ..Default::default()
        }
    }

    fn setup() -> Images {
        let mut im = Images::default();
        im.on_data(&ImageData { id: 9, format: ImageFormat::Png, width: 40, height: 60, data: vec![1; 10] });
        im.on_placements(1, vec![ImagePlacement { id: 5, image: 9, cols: 4, rows: 3, at: None, z: 0, given: 3 }]);
        im.out.clear();
        im
    }

    fn screen(rows: Vec<Vec<Cell>>) -> HashMap<PaneId, PaneScreen> {
        HashMap::from([(1, PaneScreen { lines: rows, ..Default::default() })])
    }

    #[test]
    fn blocks_merge_across_cells_and_rows() {
        let im = setup();
        // The image is 4 x 3 cells, with the top row cut off by a scroll: rows 1 and 2 show
        let rows = vec![
            vec![Cell::default(), cell(5, 1, 0), cell(5, 1, 1), cell(5, 1, 2), cell(5, 1, 3)],
            vec![Cell::default(), cell(5, 2, 0), cell(5, 2, 1), cell(5, 2, 2), cell(5, 2, 3)],
        ];
        let spots = im.spots(&screen(rows), &[(1, Rect::new(10, 3, 20, 5))]);
        assert_eq!(spots.len(), 1);
        let s = spots[0];
        assert_eq!((s.x, s.y, s.w, s.h, s.col, s.row), (11, 3, 4, 2, 0, 1));
    }

    #[test]
    fn a_floating_placement_needs_no_cells() {
        let mut im = setup();
        let float = ImagePlacement { id: 6, image: 9, cols: 4, rows: 3, at: Some((1, 2)), z: 7, given: 3 };
        im.on_placements(1, vec![float]);
        let panes = [(1, Rect::new(10, 5, 5, 20))];
        let spots = im.spots(&screen(vec![vec![Cell::default()]]), &panes);
        // The pane is 5 wide, so the 4 columns from column 2 are cut to 3
        assert_eq!(spots.len(), 1);
        let s = spots[0];
        assert_eq!((s.x, s.y, s.w, s.h, s.z), (12, 6, 3, 3, 7));
        let out = String::from_utf8(im.sync(spots)).unwrap();
        // 3 of 4 columns of 40 pixels
        assert!(out.contains("x=0,y=0,w=30,h=60,c=3,r=3,C=1,z=7"), "{out:?}");
    }

    #[test]
    fn a_whole_image_gets_only_the_sizes_that_the_program_gave() {
        let panes = [(1, Rect::new(0, 0, 20, 10))];
        for (given, want) in [(1, ",c=4,C=1"), (2, ",r=3,C=1"), (0, ",C=1"), (3, ",c=4,r=3,C=1")] {
            let mut im = setup();
            let float = ImagePlacement { id: 6, image: 9, cols: 4, rows: 3, at: Some((0, 0)), z: 0, given };
            im.on_placements(1, vec![float]);
            let spots = im.spots(&screen(vec![vec![]]), &panes);
            let out = String::from_utf8(im.sync(spots)).unwrap();
            assert!(out.contains(&format!("h=60{want}")), "{given}: {out:?}");
        }
    }

    #[test]
    fn a_hole_splits_a_block() {
        let im = setup();
        let rows = vec![vec![cell(5, 0, 0), Cell::default(), cell(5, 0, 2)]];
        let spots = im.spots(&screen(rows), &[(1, Rect::new(0, 0, 10, 5))]);
        assert_eq!(spots.len(), 2);
        assert_eq!((spots[1].x, spots[1].col, spots[1].w), (2, 2, 1));
    }

    #[test]
    fn unknown_placements_and_marks_show_nothing() {
        let im = setup();
        let rows = vec![vec![cell(6, 0, 0), cell(5, 3, 0), cell(5, 0, 4)]];
        assert!(im.spots(&screen(rows), &[(1, Rect::new(0, 0, 10, 5))]).is_empty());
        // The pane edge cuts the block
        let rows = vec![vec![cell(5, 0, 0), cell(5, 0, 1), cell(5, 0, 2)]];
        let spots = im.spots(&screen(rows), &[(1, Rect::new(0, 0, 2, 5))]);
        assert_eq!(spots[0].w, 2);
    }

    #[test]
    fn a_pane_cannot_show_the_placement_of_another_pane() {
        let im = setup();
        let screens = HashMap::from([(2, PaneScreen { lines: vec![vec![cell(5, 0, 0)]], ..Default::default() })]);
        assert!(im.spots(&screens, &[(2, Rect::new(0, 0, 10, 5))]).is_empty());
    }

    #[test]
    fn an_image_goes_to_the_terminal_once() {
        let mut im = setup();
        im.on_data(&ImageData { id: 9, format: ImageFormat::Png, width: 40, height: 60, data: vec![1; 10] });
        assert!(im.out.is_empty());
    }

    #[test]
    fn sync_places_once_and_deletes_what_moved() {
        let mut im = setup();
        let rows = vec![vec![cell(5, 1, 1), cell(5, 1, 2)]];
        let panes = [(1, Rect::new(4, 2, 10, 5))];
        let spots = im.spots(&screen(rows.clone()), &panes);
        let out = String::from_utf8(im.sync(spots.clone())).unwrap();
        // Source: 1 of 4 columns of 40 pixels, 1 of 3 rows of 60 pixels
        assert!(out.contains("\x1b[3;5H"), "{out:?}");
        assert!(out.contains("a=p,i=9,p=1,x=10,y=20,w=20,h=20,c=2,r=1,C=1,z=-1073741825,q=2"), "{out:?}");
        assert!(im.sync(spots).is_empty());
        let moved = im.spots(&screen(vec![vec![Cell::default(), cell(5, 1, 1), cell(5, 1, 2)]]), &panes);
        let out = String::from_utf8(im.sync(moved)).unwrap();
        assert!(out.contains("a=d,d=i,i=9,p=1"), "{out:?}");
        assert!(out.contains("p=2,"), "{out:?}");
        assert!(String::from_utf8(im.sync(Vec::new())).unwrap().contains("a=d,d=i,i=9,p=2"));
    }

    #[test]
    fn data_goes_out_in_chunks() {
        let mut im = Images::default();
        im.on_data(&ImageData { id: 3, format: ImageFormat::Rgb, width: 2, height: 1, data: vec![0; CHUNK * 2 + 1] });
        let out = String::from_utf8(std::mem::take(&mut im.out)).unwrap();
        let cmds: Vec<&str> = out.split("\x1b\\").filter(|c| !c.is_empty()).collect();
        assert_eq!(cmds.len(), 3);
        assert!(cmds[0].starts_with("\x1b_Ga=t,i=3,f=24,s=2,v=1,q=2,m=1;"));
        assert!(cmds[1].starts_with("\x1b_Gm=1,q=2;"));
        assert!(cmds[2].starts_with("\x1b_Gm=0,q=2;"));
    }

    #[test]
    fn dropping_an_image_frees_it() {
        let mut im = setup();
        let panes = [(1, Rect::new(0, 0, 10, 5))];
        let spots = im.spots(&screen(vec![vec![cell(5, 0, 0)]]), &panes);
        im.sync(spots);
        im.on_drop(&[9]);
        assert!(im.shown.is_empty());
        assert!(String::from_utf8(im.sync(Vec::new())).unwrap().contains("a=d,d=I,i=9"));
        assert!(im.spots(&screen(vec![vec![cell(5, 0, 0)]]), &panes).is_empty());
    }
}
