//! Images from the kitty graphics protocol
//!
//! The runner keeps the images. A placed image fills a block of grid cells with placeholder cells.
//! A placeholder cell has this char, the placement id as the fg color, and 4 marks in `extra`
//! that give the row and the column of the cell inside the image.
//! A client finds the placeholders in the screen and draws the image over them

use serde::{Deserialize, Serialize};

pub const PLACEHOLDER: char = '\u{10EEEE}';

const MARK_BASE: u32 = 0x300;
const MARK_RADIX: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    Png,
    Rgb,
    Rgba,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageData {
    pub id: u32,
    pub format: ImageFormat,
    /// Size in pixels
    pub width: u32,
    pub height: u32,
    /// PNG file, or raw pixels
    pub data: Vec<u8>,
}

/// One place where an image is shown, in cells
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePlacement {
    /// Equals the fg color of the placeholder cells, so it has 24 bits
    pub id: u32,
    pub image: u32,
    pub cols: u16,
    pub rows: u16,
    /// Set for a placement that has no cells: it floats over the pane at this (row, col)
    /// of the screen, as a program asks with `C=1`
    pub at: Option<(u16, u16)>,
    /// z-index that the program asked for; used only with `at`
    pub z: i32,
    /// Which sizes the program gave: bit 1 columns, bit 2 rows. The client sends only these
    /// for a whole image, so the real terminal keeps the exact aspect
    pub given: u8,
}

/// The marks that tell a placeholder cell its place in the image. Each number has 2 marks
pub fn marks(row: u16, col: u16) -> String {
    let mark = |n: u32| char::from_u32(MARK_BASE + n).expect("combining mark");
    let (row, col) = (row as u32, col as u32);
    [row / MARK_RADIX, row % MARK_RADIX, col / MARK_RADIX, col % MARK_RADIX].into_iter().map(mark).collect()
}

/// The row and the column from the `extra` text of a placeholder cell
pub fn read_marks(extra: &str) -> Option<(u16, u16)> {
    let mut n = extra.chars().map(|c| {
        let v = (c as u32).checked_sub(MARK_BASE)?;
        (v < MARK_RADIX).then_some(v)
    });
    let mut next = || n.next().flatten();
    let (a, b, c, d) = (next()?, next()?, next()?, next()?);
    Some(((a * MARK_RADIX + b) as u16, (c * MARK_RADIX + d) as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_round_trip() {
        for (r, c) in [(0, 0), (5, 99), (100, 7), (299, 300), (9999, 9999)] {
            assert_eq!(read_marks(&marks(r, c)), Some((r, c)));
        }
        assert_eq!(read_marks("ab"), None);
        assert_eq!(read_marks(""), None);
    }
}
