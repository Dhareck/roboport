//! Client copy of each visible pane's screen

use roboport_proto::{Cell, Cursor, PaneUpdate, SearchInfo, Size};

#[derive(Default)]
pub struct PaneScreen {
    pub size: Size,
    pub lines: Vec<Vec<Cell>>,
    pub cursor: Cursor,
    pub display_offset: u32,
    pub search: Option<SearchInfo>,
}

impl PaneScreen {
    pub fn apply(&mut self, u: PaneUpdate) {
        if self.size != u.size {
            self.size = u.size;
            self.lines = vec![Vec::new(); u.size.rows as usize];
        }
        for (row, cells) in u.lines {
            if let Some(line) = self.lines.get_mut(row as usize) {
                *line = cells;
            }
        }
        self.cursor = u.cursor;
        self.display_offset = u.display_offset;
        self.search = u.search;
    }
}
