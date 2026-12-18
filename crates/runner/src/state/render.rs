//! Attach, detach and the screen updates for a client

use super::*;

impl Runner {
    // ---- rendering ----

    pub fn attach(&self, profile: Profile, view: &View) -> Result<()> {
        let mut st = self.state();
        self.check_thread(&st, profile, view.thread)?;
        let s = st.threads.get_mut(&view.thread).unwrap();
        s.size_owner = Some(view.conn);
        s.viewport = view.viewport;
        drop(st);
        self.viewers.lock().unwrap_or_else(|e| e.into_inner()).insert(view.conn, view.thread);
        self.bump();
        Ok(())
    }

    /// A connection no longer shows a thread
    pub fn detach(&self, conn: u64) {
        self.viewers.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    }

    /// Images and placements that the client of this view does not have yet. `sent` says what the
    /// client has. Only the images are `Arc` clones under the lock, so a big image costs no copy
    pub fn render_images(&self, view: &View, sent: &mut HashMap<PaneId, ImagesSeen>) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        let st = self.state();
        let Some(thread) = st.threads.get(&view.thread) else { return out };
        // The client frees the images of panes that closed or are in another thread
        let own: HashSet<PaneId> = thread.tabs.iter().flat_map(|t| layout::panes(&t.layout)).collect();
        let gone_panes: Vec<PaneId> = sent.keys().filter(|id| !own.contains(id)).copied().collect();
        for id in gone_panes {
            if let Some(seen) = sent.remove(&id) {
                out.push(ServerMsg::Placements { pane: id, list: Vec::new() });
                if !seen.sent.is_empty() {
                    out.push(ServerMsg::ImageDrop(seen.sent.into_iter().collect()));
                }
            }
        }
        let Some(tab) = thread.tabs.get(thread.active_tab) else { return out };
        let area = Rect::new(0, 0, view.viewport.cols, view.viewport.rows);
        for (id, _) in layout::visible_rects(&tab.layout, tab.zoomed, area) {
            let Some(pane) = st.panes.get(&id) else { continue };
            let p = pane.lock();
            let images = p.term.images();
            let seen = sent.entry(id).or_default();
            if images.version() == seen.version {
                continue;
            }
            seen.version = images.version();
            let ids: HashSet<u32> = images.image_ids().into_iter().collect();
            for &image in &ids {
                if !seen.sent.contains(&image)
                    && let Some(data) = images.image(image)
                {
                    out.push(ServerMsg::ImageData(data.clone()));
                    seen.sent.insert(image);
                }
            }
            let gone: Vec<u32> = seen.sent.iter().copied().filter(|i| !ids.contains(i)).collect();
            if !gone.is_empty() {
                seen.sent.retain(|i| ids.contains(i));
                out.push(ServerMsg::ImageDrop(gone));
            }
            out.push(ServerMsg::Placements { pane: id, list: images.placements() });
        }
        out
    }

    /// Changed lines of the visible panes. None when the thread is gone
    pub fn render(&self, view: &mut View) -> Option<Vec<PaneUpdate>> {
        let st = self.state();
        let s = st.threads.get(&view.thread)?;
        let tab = s.tabs.get(s.active_tab)?;
        let owner = s.size_owner == Some(view.conn);
        let area = Rect::new(0, 0, view.viewport.cols, view.viewport.rows);
        let mut out = Vec::new();
        // Old search matches need a later frame
        let mut retry = false;
        for (id, rect) in layout::visible_rects(&tab.layout, tab.zoomed, area) {
            let Some(pane) = st.panes.get(&id) else {
                continue;
            };
            let mut p = pane.lock();
            if p.term.search_tick() {
                p.generation += 1;
            }
            retry |= p.term.search_pending();
            let want = Size::new(rect.w, rect.h);
            if owner && rect.w >= 2 && rect.h >= 1 && p.term.vt().size() != want {
                p.term.resize(want);
                p.backend.resize(id, want);
                p.generation += 1;
            }
            let seen = view.seen.entry(id).or_default();
            if seen.generation == p.generation && seen.size == p.term.vt().size() {
                continue;
            }
            let vt = p.term.vt();
            let size = vt.size();
            if seen.size != size {
                seen.hashes.clear();
            }
            seen.hashes.resize(size.rows as usize, 0);
            let mut lines = Vec::new();
            for row in 0..size.rows {
                let h = vt.line_hash(row);
                if seen.hashes[row as usize] != h || seen.size != size {
                    seen.hashes[row as usize] = h;
                    lines.push((row, vt.line(row)));
                }
            }
            let cursor = vt.cursor();
            let offset = vt.display_offset();
            let search = vt.search_info();
            if lines.is_empty()
                && cursor == seen.cursor
                && offset == seen.offset
                && search == seen.search
                && seen.size == size
            {
                seen.generation = p.generation;
                continue;
            }
            seen.generation = p.generation;
            seen.size = size;
            seen.cursor = cursor;
            seen.offset = offset;
            seen.search = search;
            // A frame has a size limit, and a screen full of long links can pass it
            for lines in split_lines(lines) {
                out.push(PaneUpdate { pane: id, size, lines, cursor, display_offset: offset, search });
            }
        }
        // Forget panes that are no longer visible so they redraw fully when shown again
        let visible: Vec<PaneId> =
            layout::visible_rects(&tab.layout, tab.zoomed, area).into_iter().map(|(id, _)| id).collect();
        view.seen.retain(|id, _| visible.contains(id));
        if retry {
            self.bump();
        }
        Some(out)
    }
}

/// Bytes that a screen update of one line can take, about
pub(super) fn line_weight(cells: &[roboport_proto::Cell]) -> usize {
    cells.iter().map(|c| 16 + c.link.as_ref().map_or(0, String::len) + c.extra.as_ref().map_or(0, String::len)).sum()
}

/// Cuts the changed lines into groups that fit in one frame. Each group is a full update
pub(super) fn split_lines(lines: Vec<(u16, Vec<roboport_proto::Cell>)>) -> Vec<Vec<(u16, Vec<roboport_proto::Cell>)>> {
    const BUDGET: usize = 2 * 1024 * 1024;
    let mut groups = vec![Vec::new()];
    let mut weight = 0;
    for line in lines {
        let w = line_weight(&line.1);
        if weight + w > BUDGET && weight > 0 {
            groups.push(Vec::new());
            weight = 0;
        }
        weight += w;
        groups.last_mut().expect("one group").push(line);
    }
    groups
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn heavy_screens_go_in_several_updates() {
        let cell = |n: usize| roboport_proto::Cell { link: Some("x".repeat(n)), ..Default::default() };
        let heavy = |row| (row, (0..1000).map(|_| cell(500)).collect::<Vec<_>>());
        // 40 lines of about 0.5 MB: 20 MB in all, and no group over the budget
        let groups = split_lines((0..40).map(heavy).collect());
        assert!(groups.len() > 1);
        assert!(groups.iter().all(|g| g.iter().map(|l| line_weight(&l.1)).sum::<usize>() <= 2 * 1024 * 1024 + 600_000));
        assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 40);
        assert_eq!(split_lines(Vec::new()).len(), 1);
    }
}
