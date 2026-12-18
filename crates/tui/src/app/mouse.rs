//! Mouse clicks, hover, drag of split lines, and the pane buttons

use super::*;

impl App {
    pub(super) fn on_mouse(&mut self, m: CME) {
        if !self.approvals.is_empty() {
            return;
        }
        if self.overlay.is_some() {
            self.on_overlay_mouse(m);
            return;
        }
        let hit = self
            .hits
            .iter()
            .find(|(r, _)| r.contains(ratatui::layout::Position::new(m.column, m.row)))
            .map(|(_, h)| *h);
        let hover = if self.drag.is_some() { self.hover } else { hit.filter(|h| !matches!(h, Hit::Pane(..))) };
        if hover != self.hover {
            self.hover = hover;
            self.dirty = true;
        }
        if self.drag.is_some() && self.on_drag(m) {
            if self.drag.is_none() {
                self.hover = hit.filter(|h| !matches!(h, Hit::Pane(..)));
            }
            self.dirty = true;
            return;
        }
        let mods = {
            let mut v = 0;
            if m.modifiers.contains(CM::SHIFT) {
                v |= mods::SHIFT;
            }
            if m.modifiers.contains(CM::ALT) {
                v |= mods::ALT;
            }
            if m.modifiers.contains(CM::CONTROL) {
                v |= mods::CTRL;
            }
            v
        };
        let btn = |b: CMB| match b {
            CMB::Left => MouseButton::Left,
            CMB::Middle => MouseButton::Middle,
            CMB::Right => MouseButton::Right,
        };
        match hit {
            Some(Hit::Sidebar(i)) => match m.kind {
                MouseEventKind::Down(CMB::Left) => self.activate_item(i),
                MouseEventKind::Down(CMB::Right) => self.open_menu(i, (m.column, m.row)),
                MouseEventKind::Down(CMB::Middle) => {
                    if let Some(Item::Thread(id)) = self.items().get(i) {
                        self.overlay = Some(Overlay::ConfirmKill(*id));
                    }
                }
                MouseEventKind::ScrollDown => self.move_selection(1),
                MouseEventKind::ScrollUp => self.move_selection(-1),
                _ => {}
            },
            Some(Hit::Split { first, second, vertical }) => {
                if let MouseEventKind::Down(CMB::Left) = m.kind {
                    self.drag = Some(Drag::Split { first, second, vertical, last: (m.column, m.row) });
                }
            }
            Some(Hit::SidebarEdge) => {
                if let MouseEventKind::Down(CMB::Left) = m.kind {
                    let double = self.last_edge_click.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                    if double {
                        self.last_edge_click = None;
                        self.set_sidebar(false);
                    } else {
                        self.last_edge_click = Some(Instant::now());
                        self.drag = Some(Drag::Sidebar);
                    }
                }
            }
            Some(Hit::SidebarHandle) => {
                if let MouseEventKind::Down(CMB::Left) = m.kind {
                    self.set_sidebar(true);
                }
            }
            Some(Hit::Tab(i)) => match m.kind {
                MouseEventKind::Down(CMB::Left) => {
                    self.select_tab(i);
                    self.drag = Some(Drag::Tab { from: i, to: i, swap: false });
                }
                MouseEventKind::Down(CMB::Middle) => self.close_tab(i),
                MouseEventKind::ScrollUp => self.step_tab(-1),
                MouseEventKind::ScrollDown => self.step_tab(1),
                _ => {}
            },
            Some(Hit::NewTab) => {
                if let (MouseEventKind::Down(CMB::Left), Some(id)) = (m.kind, self.attached) {
                    self.send(ClientMsg::NewTab { thread: id, command: None });
                }
            }
            Some(Hit::ProjectPlus(idx)) => {
                if let (MouseEventKind::Down(CMB::Left), Some(Item::Project(p))) =
                    (m.kind, self.items().get(idx).cloned())
                {
                    self.open_composer_for_project(&p);
                }
            }
            Some(Hit::PaneButton(a)) => {
                if let MouseEventKind::Down(CMB::Left) = m.kind {
                    self.pane_action(a);
                }
            }
            Some(Hit::Pane(pane, rect)) => {
                let kind = match m.kind {
                    MouseEventKind::Down(b) => MouseKind::Down(btn(b)),
                    MouseEventKind::Up(b) => MouseKind::Up(btn(b)),
                    MouseEventKind::Drag(b) => MouseKind::Drag(btn(b)),
                    MouseEventKind::Moved => MouseKind::Moved,
                    MouseEventKind::ScrollUp => MouseKind::ScrollUp,
                    MouseEventKind::ScrollDown => MouseKind::ScrollDown,
                    _ => return,
                };
                if let MouseKind::Down(_) = kind {
                    self.focus = Focus::Panes;
                    self.focus_pane(pane);
                }
                let (col, row) = (m.column - rect.x, m.row - rect.y);
                // ctrl+click on a link opens the link; the mouse capture stops the terminal from doing it
                if m.modifiers.contains(CM::CONTROL)
                    && matches!(m.kind, MouseEventKind::Down(CMB::Left) | MouseEventKind::Up(CMB::Left))
                    && let Some(url) = self.link_at(pane, col, row)
                {
                    if matches!(m.kind, MouseEventKind::Down(_)) {
                        self.open_link(&url);
                    }
                    return;
                }
                let ev = MouseEvent { kind, col, row, mods };
                self.send(ClientMsg::Input { pane, event: InputEvent::Mouse(ev) });
            }
            Some(Hit::Key(_) | Hit::PickerRow(_) | Hit::ComposerField(_) | Hit::ButtonZone) | None => {}
        }
    }

    /// Pointer shape for the outer terminal (OSC 22); empty means the default
    pub fn pointer(&self) -> &'static str {
        if let Some(Drag::Tab { from, to, .. }) = self.drag
            && from != to
        {
            return "grabbing";
        }
        match self.hover {
            Some(Hit::SidebarEdge) => "ew-resize",
            Some(Hit::Split { vertical: true, .. }) => "ew-resize",
            Some(Hit::Split { vertical: false, .. }) => "ns-resize",
            Some(
                Hit::SidebarHandle
                | Hit::Tab(_)
                | Hit::Sidebar(_)
                | Hit::NewTab
                | Hit::PaneButton(_)
                | Hit::ProjectPlus(_),
            ) => "pointer",
            _ => "",
        }
    }

    pub(super) fn open_menu(&mut self, idx: usize, at: (u16, u16)) {
        let Some(menu) = self.menu_for(idx, at) else { return };
        self.selected = idx;
        self.overlay = Some(Overlay::Menu(menu));
    }

    /// The menu of a sidebar row; the sidebar keys use the same entries
    pub(super) fn menu_for(&self, idx: usize, at: (u16, u16)) -> Option<Menu> {
        let item = self.items().get(idx).cloned()?;
        if let Item::Project(p) = item {
            // The header of the project view has no menu
            if self.scope.is_some() {
                return None;
            }
            // A project row offers only fold or unfold
            let label = if self.folded_projects.contains(&p) { "unfold" } else { "fold" };
            return Some(Menu {
                target: MenuTarget::Project(p),
                at,
                selected: 0,
                items: vec![MenuItem { label, key: 'f', action: MenuAction::ToggleProjectFold }],
            });
        }
        let Item::Thread(id) = item else { return None };
        // Same rule as toggle_done: a mark of the user or of roboport can be removed
        let done = self.threads.get(&id).is_some_and(|s| matches!(s.done, Some(DoneBy::User | DoneBy::Fetch)));
        let mut items = vec![
            MenuItem { label: "open", key: 'o', action: MenuAction::Open },
            MenuItem { label: "rename", key: 'r', action: MenuAction::Rename },
            MenuItem {
                label: if done { "remove done mark" } else { "mark done" },
                key: 'd',
                action: MenuAction::ToggleDone,
            },
            MenuItem { label: "archive", key: 'a', action: MenuAction::Archive },
            MenuItem { label: "delete", key: 'x', action: MenuAction::Delete },
        ];
        if self.descendants(id) > 0 {
            items.push(MenuItem {
                label: if self.folded.contains(&id) { "unfold helpers" } else { "fold helpers" },
                key: 'f',
                action: MenuAction::ToggleFold,
            });
        }
        Some(Menu { target: MenuTarget::Thread(id), at, selected: 0, items })
    }

    /// Close a tab. The last tab ends the thread, so that asks first
    pub(super) fn close_tab(&mut self, index: usize) {
        let Some(s) = self.thread() else { return };
        let Some(tab) = s.tabs.get(index) else { return };
        if s.tabs.len() == 1 {
            self.overlay = Some(Overlay::ConfirmKill(s.id));
            return;
        }
        let panes: Vec<PaneId> = tab.panes.iter().map(|p| p.id).collect();
        for p in panes {
            self.send(ClientMsg::ClosePane(p));
        }
    }

    pub(super) fn pane_action(&mut self, action: PaneAction) {
        let Some(pane) = self.active_pane() else { return };
        match action {
            PaneAction::SplitRight => self.send(ClientMsg::Split { pane, dir: SplitDir::Horizontal, command: None }),
            PaneAction::SplitDown => self.send(ClientMsg::Split { pane, dir: SplitDir::Vertical, command: None }),
            PaneAction::Zoom => self.send(ClientMsg::ToggleZoom(pane)),
            PaneAction::Close => {
                let last = self.thread().is_some_and(|s| s.tabs.len() == 1 && s.tabs[0].panes.len() <= 1);
                match self.attached {
                    Some(id) if last => self.overlay = Some(Overlay::ConfirmKill(id)),
                    _ => self.send(ClientMsg::ClosePane(pane)),
                }
            }
        }
    }

    /// Move what a drag holds. Returns true when the event is used up
    pub(super) fn on_drag(&mut self, m: CME) -> bool {
        if let Some(Drag::Sidebar) = self.drag {
            return match m.kind {
                MouseEventKind::Drag(CMB::Left) => {
                    let max = self.term_size.cols.saturating_sub(21).max(MIN_SIDEBAR);
                    let w = m.column.clamp(MIN_SIDEBAR, max);
                    if w != self.sidebar_width {
                        self.sidebar_width = w;
                        self.sync_viewport();
                    }
                    true
                }
                MouseEventKind::Up(_) => {
                    self.drag = None;
                    self.save_ui_state();
                    true
                }
                _ => false,
            };
        }
        if let Some(Drag::Tab { from, to, .. }) = self.drag {
            return self.on_tab_drag(m, from, to);
        }
        let Some(Drag::Split { first, second, vertical, last }) = self.drag else {
            return false;
        };
        match m.kind {
            MouseEventKind::Drag(CMB::Left) => {
                let cells = if vertical { m.column as i32 - last.0 as i32 } else { m.row as i32 - last.1 as i32 };
                if cells != 0 {
                    self.send(ClientMsg::ResizeSplit { first, second, cells: cells as i16 });
                    self.drag = Some(Drag::Split { first, second, vertical, last: (m.column, m.row) });
                }
                true
            }
            MouseEventKind::Up(_) => {
                self.drag = None;
                true
            }
            _ => false,
        }
    }

    /// Drag of a tab: the tab under the pointer is the target, and the move happens on release.
    /// With `alt` held, the two tabs swap; else the dragged tab is inserted at the target
    fn on_tab_drag(&mut self, m: CME, from: usize, to: usize) -> bool {
        let count = self.thread().map_or(0, |s| s.tabs.len());
        if from >= count || to >= count {
            self.drag = None;
            return false;
        }
        match m.kind {
            MouseEventKind::Drag(CMB::Left) => {
                let tabs =
                    || self.hits.iter().filter_map(|(r, h)| if let Hit::Tab(i) = h { Some((*r, *i)) } else { None });
                let target = tabs()
                    .find(|(r, _)| m.column >= r.x && m.column < r.x + r.width)
                    .map(|(_, i)| i)
                    .or_else(|| {
                        // Off the tabs: the nearest end
                        let first = tabs().min_by_key(|(r, _)| r.x)?;
                        let last = tabs().max_by_key(|(r, _)| r.x)?;
                        Some(if m.column < first.0.x { first.1 } else { last.1 })
                    })
                    .map_or(to, |i| i.min(count - 1));
                let swap = m.modifiers.contains(CM::ALT);
                self.drag = Some(Drag::Tab { from, to: target, swap });
                true
            }
            MouseEventKind::Up(_) => {
                self.drag = None;
                if from != to {
                    match m.modifiers.contains(CM::ALT) {
                        true => self.swap_tabs(from, to),
                        false => self.move_tab(from, to),
                    }
                }
                true
            }
            _ => false,
        }
    }
}
