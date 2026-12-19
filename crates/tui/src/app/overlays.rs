//! Popups: the keys and the mouse of the composer, pickers and dialogs

use super::*;

impl App {
    pub(super) fn overlay_key(&mut self, k: CKE) -> Effect {
        let ctrl = k.modifiers.contains(CM::CONTROL);
        let Some(ov) = self.overlay.take() else {
            return Effect::None;
        };
        if k.code == CK::Esc || (ctrl && k.code == CK::Char('c')) {
            return Effect::None;
        }
        match ov {
            // Movement keys scroll the help; other keys close it
            Overlay::Help(scroll) => {
                let scroll = match k.code {
                    CK::Down | CK::Char('j') => scroll.saturating_add(1),
                    CK::Up | CK::Char('k') => scroll.saturating_sub(1),
                    CK::PageDown | CK::Char(' ') => scroll.saturating_add(10),
                    CK::PageUp => scroll.saturating_sub(10),
                    _ => return Effect::None,
                };
                self.overlay = Some(Overlay::Help(scroll));
            }
            Overlay::Review(mut v) => {
                let page = 15;
                match k.code {
                    CK::Enter => {
                        self.say("fetching the branch from the VM...");
                        self.send(ClientMsg::Fetch(v.thread));
                        return Effect::None;
                    }
                    CK::Char('q') => return Effect::None,
                    CK::Down | CK::Char('j') => v.scroll_by(1),
                    CK::Up | CK::Char('k') => v.scroll_by(-1),
                    CK::PageDown | CK::Char(' ') => v.scroll_by(page),
                    CK::PageUp => v.scroll_by(-page),
                    CK::Home | CK::Char('g') => v.scroll = 0,
                    CK::End | CK::Char('G') => v.scroll = v.lines.len().saturating_sub(1),
                    _ => {}
                }
                self.overlay = Some(Overlay::Review(v));
            }
            Overlay::Menu(mut menu) => {
                let n = menu.items.len();
                let pick: Option<Command> = match k.code {
                    CK::Down | CK::Char('j') => {
                        menu.selected = (menu.selected + 1).min(n - 1);
                        None
                    }
                    CK::Up | CK::Char('k') => {
                        menu.selected = menu.selected.saturating_sub(1);
                        None
                    }
                    CK::Enter => Some(menu.items[menu.selected].action),
                    CK::Char(c) => menu.item_for(c).map(|i| i.action),
                    _ => None,
                };
                let Some(action) = pick else {
                    self.overlay = Some(Overlay::Menu(menu));
                    return Effect::None;
                };
                let target = menu.target;
                self.menu_action(target, action);
            }
            Overlay::ConfirmKill(id) => match k.code {
                CK::Char('y') | CK::Char('Y') => self.send(ClientMsg::KillThread { id, with_helpers: false }),
                CK::Char('a') | CK::Char('A') if self.descendants(id) > 0 => {
                    self.send(ClientMsg::KillThread { id, with_helpers: true });
                }
                _ => {}
            },
            Overlay::Saved(list) => match k.code {
                CK::Char('r') | CK::Char('R') => self.send(ClientMsg::RestoreSaved { ids: Vec::new() }),
                CK::Char('d') | CK::Char('D') => self.send(ClientMsg::DismissSaved),
                _ => self.overlay = Some(Overlay::Saved(list)),
            },
            Overlay::Palette(mut p) => {
                let n = self.palette_items(&p.query.text).len();
                match k.code {
                    CK::Enter => {
                        return match self.palette_items(&p.query.text).get(p.selected) {
                            Some(&cmd) => self.run(cmd),
                            None => Effect::None,
                        };
                    }
                    CK::Down | CK::Tab => p.selected = (p.selected + 1).min(n.saturating_sub(1)),
                    CK::Char('n') | CK::Char('j') if ctrl => p.selected = (p.selected + 1).min(n.saturating_sub(1)),
                    CK::Up | CK::BackTab => p.selected = p.selected.saturating_sub(1),
                    CK::Char('p') | CK::Char('k') if ctrl => p.selected = p.selected.saturating_sub(1),
                    _ => {
                        if p.query.key(&k) {
                            p.selected = 0;
                        }
                    }
                }
                self.overlay = Some(Overlay::Palette(p));
            }
            Overlay::Rename(id, mut buf) => {
                if k.code == CK::Enter {
                    self.send(ClientMsg::RenameThread { id, name: buf.text.clone() });
                } else {
                    buf.key(&k);
                    self.overlay = Some(Overlay::Rename(id, buf));
                }
            }
            Overlay::Picker(mut p) => {
                let n = overlay::filter(self.threads.values(), &p.query.text).len();
                match k.code {
                    CK::Enter => {
                        let list = overlay::filter(self.threads.values(), &p.query.text);
                        if let Some(s) = list.get(p.selected) {
                            let id = s.id;
                            self.attach(id);
                            self.focus = Focus::Panes;
                        }
                        return Effect::None;
                    }
                    CK::Down | CK::Tab => p.selected = (p.selected + 1).min(n.saturating_sub(1)),
                    CK::Char('n') | CK::Char('j') if ctrl => p.selected = (p.selected + 1).min(n.saturating_sub(1)),
                    CK::Up | CK::BackTab => p.selected = p.selected.saturating_sub(1),
                    CK::Char('p') | CK::Char('k') if ctrl => p.selected = p.selected.saturating_sub(1),
                    _ => {
                        if p.query.key(&k) {
                            p.selected = 0;
                        }
                    }
                }
                self.overlay = Some(Overlay::Picker(p));
            }
            Overlay::Composer(mut c) => {
                let newline = k.code == CK::Enter && (k.modifiers.contains(CM::SHIFT) || k.modifiers.contains(CM::ALT));
                match k.code {
                    CK::Char('g') if ctrl => {
                        c.field = Field::Prompt;
                        self.overlay = Some(Overlay::Composer(c));
                        return Effect::Editor;
                    }
                    CK::Enter if newline && c.field == Field::Prompt => c.prompt.insert("\n"),
                    // The project list in the Dir field takes the movement keys
                    CK::Up | CK::Char('p')
                        if c.field == Field::Dir && !c.dir_matches().is_empty() && (k.code == CK::Up || ctrl) =>
                    {
                        c.dir_sel = c.dir_sel.saturating_sub(1);
                    }
                    CK::Down | CK::Char('n')
                        if c.field == Field::Dir && !c.dir_matches().is_empty() && (k.code == CK::Down || ctrl) =>
                    {
                        c.dir_sel = (c.dir_sel + 1).min(c.dir_matches().len() - 1);
                    }
                    CK::Tab if c.field == Field::Dir && c.accept_dir() => {}
                    CK::Enter => {
                        // Enter on a typed query that is no folder takes the selected project
                        if c.field == Field::Dir && !roboport_core::config::expand_home(c.dir.text.trim()).is_dir() {
                            c.accept_dir();
                        }
                        if !self.submit_composer(&mut c) {
                            self.overlay = Some(Overlay::Composer(c));
                        }
                        return Effect::None;
                    }
                    CK::Tab | CK::Down if !(c.field == Field::Prompt && k.code == CK::Down) => c.move_field(1),
                    CK::BackTab | CK::Up if !(c.field == Field::Prompt && k.code == CK::Up) => c.move_field(-1),
                    CK::Left | CK::Char('h') if matches!(c.field, Field::Harness | Field::Isolation) => c.cycle(-1),
                    CK::Right | CK::Char('l') | CK::Char(' ')
                        if matches!(c.field, Field::Harness | Field::Isolation) =>
                    {
                        c.cycle(1)
                    }
                    _ if c.field == Field::Dir => c.dir_key(&k),
                    _ => {
                        if let Some(b) = c.active_buf() {
                            b.key(&k);
                        }
                    }
                }
                self.overlay = Some(Overlay::Composer(c));
            }
        }
        Effect::None
    }

    /// Do what a menu entry says, on what the menu acts on
    pub(super) fn menu_action(&mut self, target: MenuTarget, cmd: Command) {
        match target {
            MenuTarget::Thread(id) => {
                self.run_on(cmd, Some(id));
            }
            MenuTarget::Project(p) => self.toggle_project(&p),
        }
    }

    /// Sends the request for a new thread. False when the composer must stay open with an error
    pub(super) fn submit_composer(&mut self, c: &mut Composer) -> bool {
        if let Some(e) = c.scope_error() {
            c.error = Some(e);
            return false;
        }
        let dir = c.dir.text.trim();
        let cwd = if dir.is_empty() { None } else { Some(roboport_core::config::expand_home(dir)) };
        let name = c.name.text.trim();
        self.send(ClientMsg::CreateThread(CreateThread {
            name: (!name.is_empty()).then(|| name.to_owned()),
            cwd,
            command: c.command(),
            isolation: c.isolation,
            size: if self.viewport.cols > 0 { self.viewport } else { Size::new(80, 24) },
            parent: None,
        }));
        self.focus = Focus::Panes;
        true
    }

    pub(super) fn on_overlay_mouse(&mut self, m: CME) -> Effect {
        let pos = ratatui::layout::Position::new(m.column, m.row);
        let hit = self.hits.iter().find(|(r, _)| r.contains(pos)).map(|(_, h)| *h);
        let hover = hit.filter(|h| !matches!(h, Hit::Pane(..)));
        if hover != self.hover {
            self.hover = hover;
            self.dirty = true;
        }
        let key = |c: char| match c {
            '\x1b' => CKE::new(CK::Esc, CM::NONE),
            c => CKE::new(CK::Char(c), CM::NONE),
        };
        match (m.kind, hit) {
            (MouseEventKind::Moved, Some(Hit::PickerRow(i))) => match &mut self.overlay {
                Some(Overlay::Picker(p)) => p.selected = i,
                Some(Overlay::Palette(p)) => p.selected = i,
                _ => {}
            },
            (MouseEventKind::ScrollDown | MouseEventKind::ScrollUp, _) => {
                let down = m.kind == MouseEventKind::ScrollDown;
                let palette_len = match &self.overlay {
                    Some(Overlay::Palette(p)) => self.palette_items(&p.query.text).len(),
                    _ => 0,
                };
                match &mut self.overlay {
                    Some(Overlay::Picker(p)) => {
                        let n = overlay::filter(self.threads.values(), &p.query.text).len();
                        p.selected =
                            if down { (p.selected + 1).min(n.saturating_sub(1)) } else { p.selected.saturating_sub(1) };
                    }
                    Some(Overlay::Palette(p)) => {
                        let n = palette_len;
                        p.selected =
                            if down { (p.selected + 1).min(n.saturating_sub(1)) } else { p.selected.saturating_sub(1) };
                    }
                    Some(Overlay::Menu(_)) => {
                        self.overlay_key(CKE::new(if down { CK::Down } else { CK::Up }, CM::NONE));
                    }
                    Some(Overlay::Review(v)) => v.scroll_by(if down { 3 } else { -3 }),
                    Some(Overlay::Help(s)) => *s = if down { s.saturating_add(3) } else { s.saturating_sub(3) },
                    _ => {}
                }
            }
            (MouseEventKind::Down(CMB::Left), Some(Hit::Key(c))) => return self.overlay_key(key(c)),
            (MouseEventKind::Down(CMB::Left), Some(Hit::PickerRow(i))) => {
                if let Some(Overlay::Palette(p)) = &self.overlay {
                    let cmd = self.palette_items(&p.query.text).get(i).copied();
                    self.overlay = None;
                    return cmd.map_or(Effect::None, |c| self.run(c));
                }
                let Some(Overlay::Picker(p)) = &self.overlay else { return Effect::None };
                let id = overlay::filter(self.threads.values(), &p.query.text).get(i).map(|s| s.id);
                if let Some(id) = id {
                    self.overlay = None;
                    self.attach(id);
                    self.focus = Focus::Panes;
                }
            }
            (MouseEventKind::Down(CMB::Left), Some(Hit::ComposerField(f))) => {
                if let Some(Overlay::Composer(c)) = &mut self.overlay {
                    if c.field == f && matches!(f, Field::Harness | Field::Isolation) {
                        c.cycle(1);
                    }
                    c.field = f;
                }
            }
            (MouseEventKind::Down(_), None) => {
                let outside = self.popup.is_none_or(|r| !r.contains(pos));
                // A click outside must not throw away what the user typed in the composer
                if outside && !matches!(self.overlay, Some(Overlay::Composer(_))) {
                    self.overlay = None;
                }
            }
            _ => {}
        }
        Effect::None
    }
}
