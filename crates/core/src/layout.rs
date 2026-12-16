//! Pane layout tree math. A split leaves a 1-cell separator between its children

use roboport_proto::{Layout, PaneId, SplitDir};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    fn center2(&self) -> (i32, i32) {
        (2 * self.x as i32 + self.w as i32, 2 * self.y as i32 + self.h as i32)
    }
}

/// A separator line between two split children
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Separator {
    pub x: u16,
    pub y: u16,
    pub len: u16,
    /// Vertical line (between left and right children)
    pub vertical: bool,
    /// A pane on each side; the split of the line is their lowest common ancestor
    pub first: PaneId,
    pub second: PaneId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

fn share(avail: u16, ratio: u16) -> u16 {
    let a = ((avail as u32 * ratio as u32) / 1000) as u16;
    if avail >= 2 { a.clamp(1, avail - 1) } else { a.min(avail) }
}

fn first_pane(layout: &Layout) -> PaneId {
    match layout {
        Layout::Pane(id) => *id,
        Layout::Split { first, .. } => first_pane(first),
    }
}

fn split_area(dir: SplitDir, ratio: u16, area: Rect) -> (Rect, Rect, Separator) {
    split_area_with(dir, ratio, area, (0, 0))
}

fn split_area_with(dir: SplitDir, ratio: u16, area: Rect, ids: (PaneId, PaneId)) -> (Rect, Rect, Separator) {
    let (first, second) = ids;
    match dir {
        SplitDir::Horizontal => {
            let avail = area.w.saturating_sub(1);
            let a = share(avail, ratio);
            let b = avail - a;
            (
                Rect::new(area.x, area.y, a, area.h),
                Rect::new(area.x + a + 1, area.y, b, area.h),
                Separator { x: area.x + a, y: area.y, len: area.h, vertical: true, first, second },
            )
        }
        SplitDir::Vertical => {
            let avail = area.h.saturating_sub(1);
            let a = share(avail, ratio);
            let b = avail - a;
            (
                Rect::new(area.x, area.y, area.w, a),
                Rect::new(area.x, area.y + a + 1, area.w, b),
                Separator { x: area.x, y: area.y + a, len: area.w, vertical: false, first, second },
            )
        }
    }
}

pub fn rects(layout: &Layout, area: Rect) -> Vec<(PaneId, Rect)> {
    let mut out = Vec::new();
    walk(layout, area, &mut |l, r| {
        if let Layout::Pane(id) = l {
            out.push((*id, r));
        }
    });
    out
}

/// Rectangles of the visible panes. A zoomed pane fills the area alone
pub fn visible_rects(layout: &Layout, zoomed: Option<PaneId>, area: Rect) -> Vec<(PaneId, Rect)> {
    match zoomed {
        Some(id) if panes(layout).contains(&id) => vec![(id, area)],
        _ => rects(layout, area),
    }
}

/// Separators of the visible layout. A zoomed tab has none
pub fn visible_separators(layout: &Layout, zoomed: Option<PaneId>, area: Rect) -> Vec<Separator> {
    match zoomed {
        Some(id) if panes(layout).contains(&id) => Vec::new(),
        _ => separators(layout, area),
    }
}

pub fn separators(layout: &Layout, area: Rect) -> Vec<Separator> {
    let mut out = Vec::new();
    collect_seps(layout, area, &mut out);
    out
}

fn collect_seps(layout: &Layout, area: Rect, out: &mut Vec<Separator>) {
    if let Layout::Split { dir, ratio, first, second } = layout {
        let (a, b, sep) = split_area_with(*dir, *ratio, area, (first_pane(first), first_pane(second)));
        out.push(sep);
        collect_seps(first, a, out);
        collect_seps(second, b, out);
    }
}

fn walk(layout: &Layout, area: Rect, f: &mut impl FnMut(&Layout, Rect)) {
    f(layout, area);
    if let Layout::Split { dir, ratio, first, second } = layout {
        let (a, b, _) = split_area(*dir, *ratio, area);
        walk(first, a, f);
        walk(second, b, f);
    }
}

/// Move the nearest split line of `target` on axis `dir` by `cells`; negative goes left or up
pub fn resize(layout: &mut Layout, target: PaneId, dir: SplitDir, cells: i16, area: Rect) -> bool {
    let Layout::Split { dir: d, ratio, first, second } = layout else {
        return false;
    };
    let (a, b, _) = split_area(*d, *ratio, area);
    let done = if panes(first).contains(&target) {
        resize(first, target, dir, cells, a)
    } else if panes(second).contains(&target) {
        resize(second, target, dir, cells, b)
    } else {
        return false;
    };
    if done {
        return true;
    }
    if *d != dir {
        return false;
    }
    shift_ratio(dir, ratio, cells, area)
}

fn shift_ratio(dir: SplitDir, ratio: &mut u16, cells: i16, area: Rect) -> bool {
    let avail = match dir {
        SplitDir::Horizontal => area.w.saturating_sub(1),
        SplitDir::Vertical => area.h.saturating_sub(1),
    } as i32;
    if avail < 2 {
        return false;
    }
    let want = (share(avail as u16, *ratio) as i32 + cells as i32).clamp(1, avail - 1);
    *ratio = ((want * 1000 + avail - 1) / avail).clamp(1, 999) as u16;
    true
}

/// Move the split line whose children hold panes `a` and `b` by `cells`
pub fn resize_between(layout: &mut Layout, a: PaneId, b: PaneId, cells: i16, area: Rect) -> bool {
    let Layout::Split { dir, ratio, first, second } = layout else {
        return false;
    };
    let (ra, rb, _) = split_area(*dir, *ratio, area);
    let (a_first, b_first) = (panes(first).contains(&a), panes(first).contains(&b));
    let (a_second, b_second) = (panes(second).contains(&a), panes(second).contains(&b));
    if a_first && b_first {
        resize_between(first, a, b, cells, ra)
    } else if a_second && b_second {
        resize_between(second, a, b, cells, rb)
    } else if (a_first && b_second) || (a_second && b_first) {
        shift_ratio(*dir, ratio, cells, area)
    } else {
        false
    }
}

pub fn panes(layout: &Layout) -> Vec<PaneId> {
    match layout {
        Layout::Pane(id) => vec![*id],
        Layout::Split { first, second, .. } => {
            let mut v = panes(first);
            v.extend(panes(second));
            v
        }
    }
}

/// Replace `target` with a split of `target` and `new`
pub fn split(layout: &mut Layout, target: PaneId, dir: SplitDir, new: PaneId) -> bool {
    match layout {
        Layout::Pane(id) if *id == target => {
            *layout = Layout::Split {
                dir,
                ratio: 500,
                first: Box::new(Layout::Pane(target)),
                second: Box::new(Layout::Pane(new)),
            };
            true
        }
        Layout::Pane(_) => false,
        Layout::Split { first, second, .. } => split(first, target, dir, new) || split(second, target, dir, new),
    }
}

/// Remove a pane. Returns None when the layout becomes empty
pub fn remove(layout: Layout, target: PaneId) -> Option<Layout> {
    match layout {
        Layout::Pane(id) if id == target => None,
        Layout::Pane(_) => Some(layout),
        Layout::Split { dir, ratio, first, second } => match (remove(*first, target), remove(*second, target)) {
            (Some(a), Some(b)) => Some(Layout::Split { dir, ratio, first: Box::new(a), second: Box::new(b) }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        },
    }
}

/// Closest pane in a direction, by distance between centers
pub fn neighbor(rects: &[(PaneId, Rect)], from: PaneId, dir: Direction) -> Option<PaneId> {
    let (_, cur) = rects.iter().find(|(id, _)| *id == from)?;
    let (cx, cy) = cur.center2();
    rects
        .iter()
        .filter(|(id, r)| {
            *id != from
                && match dir {
                    Direction::Left => r.x + r.w <= cur.x,
                    Direction::Right => r.x >= cur.x + cur.w,
                    Direction::Up => r.y + r.h <= cur.y,
                    Direction::Down => r.y >= cur.y + cur.h,
                }
        })
        .min_by_key(|(_, r)| {
            let (x, y) = r.center2();
            let (main, cross) = match dir {
                Direction::Left | Direction::Right => ((x - cx).abs(), (y - cy).abs()),
                Direction::Up | Direction::Down => ((y - cy).abs(), (x - cx).abs()),
            };
            // Prefer panes that overlap on the cross axis
            main + 2 * cross
        })
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_pane_fills_area() {
        let l = Layout::Pane(1);
        assert_eq!(rects(&l, Rect::new(0, 0, 80, 24)), vec![(1, Rect::new(0, 0, 80, 24))]);
        assert!(separators(&l, Rect::new(0, 0, 80, 24)).is_empty());
    }

    #[test]
    fn split_and_remove() {
        let mut l = Layout::Pane(1);
        assert!(split(&mut l, 1, SplitDir::Horizontal, 2));
        assert!(split(&mut l, 2, SplitDir::Vertical, 3));
        let r = rects(&l, Rect::new(0, 0, 81, 25));
        assert_eq!(r[0], (1, Rect::new(0, 0, 40, 25)));
        assert_eq!(r[1], (2, Rect::new(41, 0, 40, 12)));
        assert_eq!(r[2], (3, Rect::new(41, 13, 40, 12)));
        assert_eq!(neighbor(&r, 1, Direction::Right), Some(2));
        assert_eq!(neighbor(&r, 3, Direction::Up), Some(2));
        assert_eq!(neighbor(&r, 1, Direction::Left), None);
        let l = remove(l, 2).unwrap();
        assert_eq!(panes(&l), vec![1, 3]);
        let l = remove(l, 1).unwrap();
        assert_eq!(l, Layout::Pane(3));
        assert_eq!(remove(l, 3), None);
    }

    #[test]
    fn resize_moves_the_nearest_split_line() {
        let area = Rect::new(0, 0, 81, 25);
        let mut l = Layout::Pane(1);
        split(&mut l, 1, SplitDir::Horizontal, 2);
        split(&mut l, 2, SplitDir::Vertical, 3);
        // Pane 1 grows by 1 column, so the line moves right
        assert!(resize(&mut l, 1, SplitDir::Horizontal, 1, area));
        let r = rects(&l, area);
        assert_eq!((r[0].1.w, r[1].1.w), (41, 39));
        // Pane 3 has no horizontal split of its own, so its parent line moves
        assert!(resize(&mut l, 3, SplitDir::Horizontal, -3, area));
        assert_eq!(rects(&l, area)[0].1.w, 38);
        // The vertical line moves down by 2 rows
        assert!(resize(&mut l, 2, SplitDir::Vertical, 2, area));
        let r = rects(&l, area);
        assert_eq!((r[1].1.h, r[2].1.h), (14, 10));
        // Both children keep 1 cell or more
        assert!(resize(&mut l, 1, SplitDir::Horizontal, -500, area));
        assert_eq!(rects(&l, area)[0].1.w, 1);
        assert!(resize(&mut l, 1, SplitDir::Horizontal, 500, area));
        assert_eq!(rects(&l, area)[1].1.w, 1);
    }

    #[test]
    fn resize_between_moves_the_split_of_two_panes() {
        let area = Rect::new(0, 0, 81, 25);
        // Outer line has nested splits on both sides
        let mut l = Layout::Pane(1);
        split(&mut l, 1, SplitDir::Horizontal, 2);
        split(&mut l, 1, SplitDir::Vertical, 3);
        split(&mut l, 2, SplitDir::Vertical, 4);
        let seps = separators(&l, area);
        let outer = seps[0];
        assert_eq!((outer.first, outer.second), (1, 2));
        assert!(resize_between(&mut l, outer.first, outer.second, 5, area));
        let r = rects(&l, area);
        assert_eq!(r.iter().find(|(id, _)| *id == 1).unwrap().1.w, 45);
        assert_eq!(r.iter().find(|(id, _)| *id == 4).unwrap().1.w, 35);
        // An inner line moves alone
        let inner = separators(&l, area)[2];
        assert_eq!((inner.first, inner.second), (2, 4));
        assert!(resize_between(&mut l, inner.first, inner.second, -2, area));
        let r = rects(&l, area);
        assert_eq!(r.iter().find(|(id, _)| *id == 2).unwrap().1.h, 10);
        assert_eq!(r.iter().find(|(id, _)| *id == 1).unwrap().1.w, 45);
        // Clamped, and unknown panes fail
        assert!(resize_between(&mut l, 1, 2, 500, area));
        assert_eq!(rects(&l, area).iter().find(|(id, _)| *id == 2).unwrap().1.w, 1);
        assert!(!resize_between(&mut l, 1, 9, 1, area));
    }

    #[test]
    fn resize_without_a_split_on_the_axis_fails() {
        let area = Rect::new(0, 0, 81, 25);
        let mut l = Layout::Pane(1);
        assert!(!resize(&mut l, 1, SplitDir::Horizontal, 1, area));
        split(&mut l, 1, SplitDir::Horizontal, 2);
        assert!(!resize(&mut l, 1, SplitDir::Vertical, 1, area));
        assert!(!resize(&mut l, 9, SplitDir::Horizontal, 1, area));
    }

    #[test]
    fn zoomed_pane_fills_area() {
        let mut l = Layout::Pane(1);
        split(&mut l, 1, SplitDir::Horizontal, 2);
        let area = Rect::new(0, 0, 81, 25);
        assert_eq!(visible_rects(&l, Some(2), area), vec![(2, area)]);
        assert!(visible_separators(&l, Some(2), area).is_empty());
        assert_eq!(visible_rects(&l, None, area), rects(&l, area));
        // A zoom on a pane that is not in the layout is ignored
        assert_eq!(visible_rects(&l, Some(9), area), rects(&l, area));
        assert_eq!(visible_separators(&l, Some(9), area).len(), 1);
    }

    #[test]
    fn tiny_area_does_not_panic() {
        let mut l = Layout::Pane(1);
        split(&mut l, 1, SplitDir::Horizontal, 2);
        for w in 0..4 {
            let _ = rects(&l, Rect::new(0, 0, w, w));
        }
    }
}
