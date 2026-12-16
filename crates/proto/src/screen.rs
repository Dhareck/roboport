use serde::{Deserialize, Serialize};

use crate::{PaneId, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Palette colors stay indexed so the real terminal draws them with its own theme
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(Rgb),
}

pub mod flags {
    pub const BOLD: u16 = 1;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const INVERSE: u16 = 1 << 4;
    pub const HIDDEN: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const UNDERCURL: u16 = 1 << 7;
    pub const DOUBLE_UNDERLINE: u16 = 1 << 8;
    /// First half of a wide char
    pub const WIDE: u16 = 1 << 9;
    /// Second half of a wide char, draw nothing
    pub const WIDE_SPACER: u16 = 1 << 10;
    /// Part of a search match
    pub const MATCH: u16 = 1 << 11;
    /// Part of the current search match
    pub const MATCH_CURRENT: u16 = 1 << 12;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    pub ch: char,
    /// Zero-width chars that follow `ch` (combining marks, variation selectors)
    pub extra: Option<String>,
    pub fg: Color,
    pub bg: Color,
    pub flags: u16,
    /// OSC 8 link target, only safe URLs
    pub link: Option<String>,
}

impl Default for Cell {
    fn default() -> Self {
        Self { ch: ' ', extra: None, fg: Color::Default, bg: Color::Default, flags: 0, link: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
    pub shape: CursorShape,
}

/// State of a scrollback search
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchInfo {
    /// Number of the current match, from 1; 0 when there is no match
    pub current: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneUpdate {
    pub pane: PaneId,
    pub size: Size,
    /// Changed lines only, by row index
    pub lines: Vec<(u16, Vec<Cell>)>,
    pub cursor: Cursor,
    /// Lines scrolled back into history, 0 = live view
    pub display_offset: u32,
    /// Set while a search is active
    pub search: Option<SearchInfo>,
}
