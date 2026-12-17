//! Plain text search over the scrollback and the visible rows

use std::collections::HashMap;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell as TermCell, Flags};

/// A run of cells of one grid line: `start..end` columns
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seg {
    pub line: i32,
    pub start: usize,
    pub end: usize,
}

/// One match; a match over wrapped rows has more than 1 segment
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub segs: Vec<Seg>,
}

impl Match {
    /// Grid line of the first cell
    pub fn line(&self) -> i32 {
        self.segs[0].line
    }
}

/// Smart case: a query with no upper case letter ignores case
pub fn fold(c: char, ignore_case: bool) -> char {
    if !ignore_case {
        return c;
    }
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

pub fn ignores_case(query: &str) -> bool {
    !query.chars().any(char::is_uppercase)
}

struct Ch {
    c: char,
    line: i32,
    start: usize,
    end: usize,
}

/// A search stops here; more matches cost memory and no one reads them
pub const MAX_MATCHES: usize = 10_000;
pub const MAX_QUERY: usize = 256;

/// All non-overlapping matches, in order from the oldest line
pub fn find(grid: &Grid<TermCell>, query: &str) -> Vec<Match> {
    let ic = ignores_case(query);
    let needle: Vec<char> = query.chars().take(MAX_QUERY).map(|c| fold(c, ic)).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let cols = grid.columns();
    let top = grid.topmost_line().0;
    let bottom = grid.bottommost_line().0;
    let mut out = Vec::new();
    let mut hay: Vec<Ch> = Vec::new();
    for line in top..=bottom {
        let row = &grid[Line(line)];
        let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let mut used = cols;
        if !wrapped {
            // Trailing blanks are no text
            while used > 0 && row[Column(used - 1)].c == ' ' && row[Column(used - 1)].zerowidth().is_none() {
                used -= 1;
            }
        }
        let mut x = 0;
        while x < used {
            let cell = &row[Column(x)];
            let skip = cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            if !skip {
                let w = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
                let c = if cell.c == '\t' { ' ' } else { cell.c };
                hay.push(Ch { c: fold(c, ic), line, start: x, end: (x + w).min(cols) });
            }
            x += 1;
        }
        if !wrapped || line == bottom {
            find_in(&hay, &needle, &mut out);
            hay.clear();
            if out.len() >= MAX_MATCHES {
                break;
            }
        }
    }
    out
}

fn find_in(hay: &[Ch], needle: &[char], out: &mut Vec<Match>) {
    let n = needle.len();
    let mut i = 0;
    while i + n <= hay.len() && out.len() < MAX_MATCHES {
        if hay[i..i + n].iter().zip(needle).all(|(h, c)| h.c == *c) {
            let mut segs: Vec<Seg> = Vec::new();
            for h in &hay[i..i + n] {
                match segs.last_mut() {
                    Some(s) if s.line == h.line => s.end = h.end,
                    _ => segs.push(Seg { line: h.line, start: h.start, end: h.end }),
                }
            }
            out.push(Match { segs });
            i += n;
        } else {
            i += 1;
        }
    }
}

/// The matches of one query and the current one
#[derive(Default)]
pub struct Search {
    pub query: String,
    pub matches: Vec<Match>,
    pub current: Option<usize>,
    /// Segments by grid line: start, end, match index
    by_line: HashMap<i32, Vec<(usize, usize, usize)>>,
}

impl Search {
    pub fn new(query: &str) -> Self {
        Self { query: query.to_owned(), ..Self::default() }
    }

    pub fn set_matches(&mut self, matches: Vec<Match>) {
        self.by_line.clear();
        for (i, m) in matches.iter().enumerate() {
            for s in &m.segs {
                self.by_line.entry(s.line).or_default().push((s.start, s.end, i));
            }
        }
        self.matches = matches;
    }

    /// The match flag of one cell: none, a match, or the current match
    pub fn at(&self, line: i32, col: usize) -> Option<bool> {
        let segs = self.by_line.get(&line)?;
        segs.iter().find(|(s, e, _)| (*s..*e).contains(&col)).map(|(_, _, i)| Some(*i) == self.current)
    }

    /// Index of the match nearest to a grid line
    pub fn nearest(&self, line: i32) -> Option<usize> {
        (0..self.matches.len()).min_by_key(|&i| (self.matches[i].line() - line).abs())
    }

    pub fn step(&mut self, forward: bool) {
        let n = self.matches.len();
        if n == 0 {
            self.current = None;
            return;
        }
        self.current = Some(match (self.current, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }
}
