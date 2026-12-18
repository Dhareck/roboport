//! Terminal events: keys, the prefix menu, search, the host clipboard and links

use super::*;

impl App {
    // ---- terminal events ----

    pub fn on_event(&mut self, ev: Event) -> Effect {
        // Pointer motion draws only when the part under the pointer changes
        if !matches!(&ev, Event::Mouse(m) if m.kind == MouseEventKind::Moved) {
            self.dirty = true;
        }
        match ev {
            Event::Key(k) => {
                if k.kind == crossterm::event::KeyEventKind::Release {
                    return Effect::None;
                }
                self.on_key(k)
            }
            Event::Paste(_) if !self.approvals.is_empty() => Effect::None,
            Event::Paste(text) => {
                let text = cap_paste(text);
                if let Some(ov) = &mut self.overlay {
                    match ov {
                        Overlay::Composer(c) => {
                            if c.field == Field::Dir {
                                c.dir_query = false;
                            }
                            if let Some(b) = c.active_buf() {
                                b.insert(&text);
                            }
                        }
                        Overlay::Picker(p) => p.query.insert(&text),
                        Overlay::Rename(_, b) => b.insert(&text),
                        _ => {}
                    }
                } else if let Some(s) = self.search.as_mut().filter(|s| s.editing) {
                    s.buf.insert(&text);
                    self.send_query();
                } else if let Some(p) = self.active_pane() {
                    self.send(ClientMsg::Input { pane: p, event: InputEvent::Paste(text) });
                }
                Effect::None
            }
            Event::Mouse(m) => {
                self.on_mouse(m);
                Effect::None
            }
            Event::Resize(w, h) => {
                self.term_size = Size::new(w, h);
                self.sync_viewport();
                Effect::None
            }
            Event::FocusGained | Event::FocusLost => {
                let f = matches!(ev, Event::FocusGained);
                self.term_focused = f;
                if let Some(p) = self.active_pane() {
                    self.send(ClientMsg::Input { pane: p, event: InputEvent::Focus(f) });
                }
                Effect::None
            }
        }
    }

    /// While an approval shows, all keys go to it and never to a pane
    pub(super) fn approval_key(&mut self, k: CKE) -> Effect {
        let Some((a, shown)) = self.approvals.first() else { return Effect::None };
        if shown.elapsed() < APPROVAL_ARM {
            return Effect::None;
        }
        let allow = match k.code {
            CK::Char('y') if k.modifiers.difference(CM::SHIFT).is_empty() => true,
            CK::Char('n') | CK::Esc => false,
            _ => return Effect::None,
        };
        let id = a.id;
        self.send(ClientMsg::Approve { id, allow });
        self.approvals.remove(0);
        self.sync_viewport();
        self.say(if allow { "approved" } else { "denied" });
        Effect::None
    }

    pub(super) fn on_key(&mut self, k: CKE) -> Effect {
        if !self.approvals.is_empty() {
            return self.approval_key(k);
        }
        if self.overlay.is_some() {
            return self.overlay_key(k);
        }
        if self.prefix_pending {
            self.prefix_pending = false;
            return self.prefix_action(k);
        }
        if self.prefix.matches(&k) {
            self.prefix_pending = true;
            return Effect::None;
        }
        if self.search.as_ref().is_some_and(|s| Some(s.pane) != self.active_pane()) {
            self.end_search();
        }
        if self.search.is_some() && self.focus == Focus::Panes && k.modifiers != CM::ALT {
            return self.search_key(k);
        }
        let alt = k.modifiers == CM::ALT;
        if alt {
            match k.code {
                CK::Char('h') => return self.focus_dir(Direction::Left),
                CK::Char('j') => return self.focus_dir(Direction::Down),
                CK::Char('k') => return self.focus_dir(Direction::Up),
                CK::Char('l') => return self.focus_dir(Direction::Right),
                CK::Char('n') => {
                    self.cycle_thread(1);
                    return Effect::None;
                }
                CK::Char('p') => {
                    self.cycle_thread(-1);
                    return Effect::None;
                }
                CK::Char(c @ '1'..='9') => {
                    self.select_tab(c as usize - '1' as usize);
                    return Effect::None;
                }
                _ => {}
            }
        }
        if self.focus == Focus::Sidebar {
            return self.sidebar_key(k);
        }
        // A DevVM has no clipboard, so ctrl+v pastes from the host clipboard
        if k.code == CK::Char('v')
            && k.modifiers == CM::CONTROL
            && self.thread().is_some_and(|s| s.isolation == Isolation::DevVm)
            && let Some(p) = self.active_pane()
        {
            self.paste_host_clipboard(p, to_proto(&k));
            return Effect::None;
        }
        if let (Some(p), Some(key)) = (self.active_pane(), to_proto(&k)) {
            self.send(ClientMsg::Input { pane: p, event: InputEvent::Key(key) });
        }
        Effect::None
    }

    /// End the search and go back to the live view
    pub(super) fn end_search(&mut self) {
        if let Some(s) = self.search.take()
            && self.screens.contains_key(&s.pane)
        {
            self.send(ClientMsg::SearchEnd(s.pane));
        }
    }

    pub(super) fn send_query(&mut self) {
        if let Some(s) = &self.search {
            let (pane, query) = (s.pane, s.buf.text.clone());
            self.send(ClientMsg::Search { pane, query });
        }
    }

    pub(super) fn search_key(&mut self, k: CKE) -> Effect {
        let Some(s) = &mut self.search else { return Effect::None };
        let ctrl = k.modifiers.contains(CM::CONTROL);
        if k.code == CK::Esc || (ctrl && k.code == CK::Char('c')) {
            self.end_search();
            return Effect::None;
        }
        let pane = s.pane;
        if s.editing {
            if k.code == CK::Enter {
                if s.buf.text.is_empty() {
                    self.end_search();
                } else {
                    s.editing = false;
                }
            } else if s.buf.key(&k) {
                self.send_query();
            }
            return Effect::None;
        }
        match k.code {
            CK::Char('n') => self.send(ClientMsg::SearchStep { pane, forward: true }),
            CK::Char('N') => self.send(ClientMsg::SearchStep { pane, forward: false }),
            CK::Char('/') => s.editing = true,
            CK::PageUp => {
                let d = (self.viewport.rows / 2).max(1) as i32;
                self.send(ClientMsg::Scroll { pane, delta: d });
            }
            CK::PageDown => {
                let d = (self.viewport.rows / 2).max(1) as i32;
                self.send(ClientMsg::Scroll { pane, delta: -d });
            }
            _ => {}
        }
        Effect::None
    }

    pub(super) fn sidebar_key(&mut self, k: CKE) -> Effect {
        match k.code {
            CK::Char('j') | CK::Down => self.move_selection(1),
            CK::Char('k') | CK::Up => self.move_selection(-1),
            CK::Enter | CK::Char('o') => self.activate_item(self.selected),
            CK::Char(' ') | CK::Tab => self.toggle_fold(),
            CK::Char('l') | CK::Esc | CK::Right => self.focus = Focus::Panes,
            CK::Char('x') | CK::Char('d') => {
                if let Some(Item::Thread(id)) = self.items().get(self.selected) {
                    self.overlay = Some(Overlay::ConfirmKill(*id));
                }
            }
            CK::Char('D') => {
                if let Some(Item::Thread(id)) = self.items().get(self.selected).cloned() {
                    self.toggle_done(id);
                }
            }
            CK::Char('r') => {
                if let Some(Item::Thread(id)) = self.items().get(self.selected)
                    && let Some(s) = self.threads.get(id)
                {
                    self.overlay = Some(Overlay::Rename(*id, TextBuf::new(&s.name, false)));
                }
            }
            CK::Char('c') | CK::Char('n') => self.open_composer(),
            CK::Char('/') => self.overlay = Some(Overlay::Picker(Picker::new())),
            _ => {}
        }
        Effect::None
    }

    pub(super) fn focus_dir(&mut self, dir: Direction) -> Effect {
        if self.focus == Focus::Sidebar {
            if dir == Direction::Right {
                self.focus = Focus::Panes;
            } else if dir == Direction::Down {
                self.move_selection(1);
            } else if dir == Direction::Up {
                self.move_selection(-1);
            }
            return Effect::None;
        }
        let Some(s) = self.thread() else {
            if self.sidebar_visible && dir == Direction::Left {
                self.focus = Focus::Sidebar;
            }
            return Effect::None;
        };
        let Some(tab) = s.active_tab() else {
            return Effect::None;
        };
        let area = roboport_core::Rect::new(0, 0, self.viewport.cols, self.viewport.rows);
        let rects = layout::visible_rects(&tab.layout, tab.zoomed, area);
        match layout::neighbor(&rects, tab.active_pane, dir) {
            Some(p) => self.focus_pane(p),
            None if dir == Direction::Left && self.sidebar_visible => self.focus = Focus::Sidebar,
            None => {}
        }
        Effect::None
    }

    pub(super) fn focus_pane(&mut self, pane: PaneId) {
        let Some(id) = self.attached else { return };
        let old = self.active_pane();
        if old == Some(pane) {
            return;
        }
        if let Some(s) = self.threads.get_mut(&id)
            && let Some(t) = s.tabs.get_mut(s.active_tab)
        {
            t.active_pane = pane;
        }
        if let Some(o) = old {
            self.send(ClientMsg::Input { pane: o, event: InputEvent::Focus(false) });
        }
        self.send(ClientMsg::FocusPane(pane));
        self.send(ClientMsg::Input { pane, event: InputEvent::Focus(true) });
    }

    pub(super) fn select_tab(&mut self, index: usize) {
        if let Some(id) = self.attached {
            self.send(ClientMsg::SelectTab { thread: id, index });
        }
    }

    pub(super) fn move_tab(&mut self, from: usize, to: usize) {
        if let Some(id) = self.attached {
            self.send(ClientMsg::MoveTab { thread: id, from, to });
        }
    }

    pub(super) fn swap_tabs(&mut self, a: usize, b: usize) {
        if let Some(id) = self.attached {
            self.send(ClientMsg::SwapTabs { thread: id, a, b });
        }
    }

    pub fn open_composer(&mut self) {
        let dir = self.thread().map(|s| s.cwd.clone()).unwrap_or_else(|| self.cwd.clone());
        self.composer_at(dir);
    }

    /// Open the composer at the folder of the most recently active thread of a sidebar project.
    /// The name is the group key of `tree_items`: the git repo name, or `~` without a repo
    pub fn open_composer_for_project(&mut self, project: &str) {
        let dir = self
            .threads
            .values()
            .filter(|s| s.project.clone().unwrap_or_else(|| "~".into()) == project)
            .max_by_key(|s| s.last_activity)
            .map(|s| s.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        self.composer_at(dir);
    }

    fn composer_at(&mut self, dir: PathBuf) {
        self.overlay = Some(Overlay::Composer(Box::new(Composer::new(&self.config, &dir))));
    }

    /// The which-key entries: (key, label)
    pub fn prefix_menu(&self) -> Vec<(&'static str, &'static str)> {
        let mut v = vec![
            ("c", "new thread"),
            ("t", "new tab"),
            ("v", "split right"),
            ("s", "split down"),
            ("x", "close pane"),
            ("z", "zoom pane"),
            ("h/j/k/l", "focus pane"),
            ("H/J/K/L", "resize pane (repeats)"),
            ("[ / ]", "prev/next tab"),
            ("{ / }", "move tab left/right"),
            ("n / p", "next/prev thread"),
            ("f", "find thread"),
            ("r", "rename thread"),
            ("X", "kill thread"),
            ("D", "mark thread done, or undo"),
            ("G", "review DevVM branch (diff), then fetch"),
            ("g", "fetch DevVM branch into your repo"),
            ("PgUp/PgDn", "scroll"),
            ("/", "search scrollback"),
        ];
        if self.mode == Mode::Ide {
            v.push(("b", "toggle sidebar"));
            v.push(("e", "focus sidebar"));
            v.push(("q", "quit (threads keep running)"));
        } else {
            v.push(("d", "detach"));
        }
        v.push(("?", "help"));
        v
    }

    pub(super) fn prefix_action(&mut self, k: CKE) -> Effect {
        if self.prefix.matches(&k) {
            // Prefix twice sends the prefix key itself to the pane
            if let (Some(p), Some(key)) = (self.active_pane(), to_proto(&k)) {
                self.send(ClientMsg::Input { pane: p, event: InputEvent::Key(key) });
            }
            return Effect::None;
        }
        let pane = self.active_pane();
        let sid = self.attached;
        match k.code {
            CK::Esc => {}
            CK::Char('c') => self.open_composer(),
            CK::Char('t') => {
                if let Some(id) = sid {
                    self.send(ClientMsg::NewTab { thread: id, command: None });
                }
            }
            CK::Char('v') | CK::Char('%') | CK::Char('|') => {
                if let Some(p) = pane {
                    self.send(ClientMsg::Split { pane: p, dir: SplitDir::Horizontal, command: None });
                }
            }
            CK::Char('s') | CK::Char('"') | CK::Char('-') => {
                if let Some(p) = pane {
                    self.send(ClientMsg::Split { pane: p, dir: SplitDir::Vertical, command: None });
                }
            }
            CK::Char('x') => {
                if let Some(p) = pane {
                    self.send(ClientMsg::ClosePane(p));
                }
            }
            CK::Char(c @ ('H' | 'J' | 'K' | 'L')) => {
                let (dir, cells) = match c {
                    'H' => (SplitDir::Horizontal, -1),
                    'L' => (SplitDir::Horizontal, 1),
                    'K' => (SplitDir::Vertical, -1),
                    _ => (SplitDir::Vertical, 1),
                };
                if let Some(p) = pane {
                    self.send(ClientMsg::ResizePane { pane: p, dir, cells });
                }
                // The menu stays open, so the key repeats
                self.prefix_pending = true;
            }
            CK::Char('z') => {
                if let Some(p) = pane {
                    self.send(ClientMsg::ToggleZoom(p));
                }
            }
            CK::Char('g') => match self.thread() {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("fetching the branch from the VM...");
                    self.send(ClientMsg::Fetch(id));
                }
                _ => self.say("fetch works on DevVM threads only"),
            },
            CK::Char('G') => match self.thread() {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("reading the diff from the VM...");
                    self.review_pending = Some(id);
                    self.send(ClientMsg::Review(id));
                }
                _ => self.say("review works on DevVM threads only"),
            },
            CK::Char('X') => {
                if let Some(id) = sid {
                    self.overlay = Some(Overlay::ConfirmKill(id));
                }
            }
            CK::Char('D') => {
                if let Some(id) = sid {
                    self.toggle_done(id);
                }
            }
            CK::Char('h') => return self.focus_dir(Direction::Left),
            CK::Char('j') => return self.focus_dir(Direction::Down),
            CK::Char('k') => return self.focus_dir(Direction::Up),
            CK::Char('l') => return self.focus_dir(Direction::Right),
            CK::Char(']') => self.step_tab(1),
            CK::Char('[') => self.step_tab(-1),
            CK::Char('}') => self.shift_tab(1),
            CK::Char('{') => self.shift_tab(-1),
            CK::Char(c @ '1'..='9') => self.select_tab(c as usize - '1' as usize),
            CK::Char('n') => self.cycle_thread(1),
            CK::Char('p') => self.cycle_thread(-1),
            CK::Char('f') | CK::Char('w') => self.overlay = Some(Overlay::Picker(Picker::new())),
            CK::Char('r') => {
                if let Some(s) = self.thread() {
                    let (id, name) = (s.id, s.name.clone());
                    self.overlay = Some(Overlay::Rename(id, TextBuf::new(&name, false)));
                }
            }
            CK::Char('b') if self.mode == Mode::Ide => {
                self.set_sidebar(!self.sidebar_visible);
            }
            CK::Char('e') if self.mode == Mode::Ide => {
                self.set_sidebar(true);
                self.focus = Focus::Sidebar;
            }
            CK::PageUp | CK::Char('u') => {
                if let Some(p) = pane {
                    let d = (self.viewport.rows / 2).max(1) as i32;
                    self.send(ClientMsg::Scroll { pane: p, delta: d });
                }
            }
            CK::PageDown => {
                if let Some(p) = pane {
                    let d = (self.viewport.rows / 2).max(1) as i32;
                    self.send(ClientMsg::Scroll { pane: p, delta: -d });
                }
            }
            CK::Char('/') => {
                if let Some(p) = pane {
                    self.search = Some(SearchUi { pane: p, buf: TextBuf::new("", false), editing: true });
                }
            }
            CK::Char('?') => self.overlay = Some(Overlay::Help),
            CK::Char('q') | CK::Char('d') => return Effect::Quit,
            _ => self.say(format!("no action for that key after {}", self.prefix.label())),
        }
        Effect::None
    }

    pub(super) fn step_tab(&mut self, delta: isize) {
        if let Some(s) = self.thread() {
            let n = s.tabs.len() as isize;
            if n > 0 {
                let i = ((s.active_tab as isize + delta).rem_euclid(n)) as usize;
                self.select_tab(i);
            }
        }
    }

    /// Move the active tab by `delta` places; it wraps at the ends
    pub(super) fn shift_tab(&mut self, delta: isize) {
        let Some(s) = self.thread() else { return };
        let n = s.tabs.len() as isize;
        if n > 1 {
            let from = s.active_tab;
            let to = (from as isize + delta).rem_euclid(n) as usize;
            self.move_tab(from, to);
        }
    }

    /// Reads the host clipboard on its own thread: the tools can take seconds, and the IDE must keep
    /// drawing. An empty clipboard sends the key itself
    pub(super) fn paste_host_clipboard(&mut self, pane: PaneId, key: Option<roboport_proto::KeyEvent>) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let msg = match crate::clipboard::read() {
                Some(crate::clipboard::Clip::Text(text)) => {
                    Some(ClientMsg::Input { pane, event: InputEvent::Paste(cap_paste(text)) })
                }
                Some(crate::clipboard::Clip::Png(png)) => Some(ClientMsg::PasteImage { pane, png }),
                None => key.map(|k| ClientMsg::Input { pane, event: InputEvent::Key(k) }),
            };
            if let Some(m) = msg {
                let _ = tx.send(m);
            }
        });
    }

    pub(super) fn link_at(&self, pane: PaneId, col: u16, row: u16) -> Option<String> {
        self.screens.get(&pane)?.lines.get(row as usize)?.get(col as usize)?.link.clone()
    }

    pub(super) fn open_link(&mut self, url: &str) {
        let lower = url.to_ascii_lowercase();
        if !["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s)) || url.chars().any(char::is_control)
        {
            return;
        }
        // The runner only passes http, https and mailto links; the URL goes as one argument, never through a shell
        let ok = std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|mut c| std::thread::spawn(move || c.wait()))
            .is_ok();
        self.say(if ok { format!("opened {url}") } else { "xdg-open failed".into() });
    }
}
