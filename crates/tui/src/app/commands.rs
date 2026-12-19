//! Run named commands, and the command palette

use super::*;
use crate::commands::Command;
use crate::keys::KeyContext;

impl App {
    /// Run a command on the attached thread
    pub fn run(&mut self, cmd: Command) -> Effect {
        self.run_on(cmd, self.attached)
    }

    /// Run a command. Thread commands act on `thread`: the attached thread, a sidebar row or a menu target
    pub fn run_on(&mut self, cmd: Command, thread: Option<ThreadId>) -> Effect {
        use Command::*;
        if !self.can_run(cmd) {
            self.say(format!("{} works in the IDE only", cmd.title()));
            return Effect::None;
        }
        let pane = self.active_pane();
        let sid = self.attached;
        let half = (self.viewport.rows / 2).max(1) as i32;
        match cmd {
            ThreadNew => self.open_composer(),
            TabNew => {
                if let Some(id) = sid {
                    self.send(ClientMsg::NewTab { thread: id, command: None });
                }
            }
            SplitRight | SplitDown => {
                let dir = if cmd == SplitRight { SplitDir::Horizontal } else { SplitDir::Vertical };
                if let Some(p) = pane {
                    self.send(ClientMsg::Split { pane: p, dir, command: None });
                }
            }
            PaneClose => {
                let Some(p) = pane else { return Effect::None };
                // The last pane ends the thread, so that asks first
                let last = self.thread().is_some_and(|s| s.tabs.len() == 1 && s.tabs[0].panes.len() <= 1);
                match sid {
                    Some(id) if last => self.overlay = Some(Overlay::ConfirmKill(id)),
                    _ => self.send(ClientMsg::ClosePane(p)),
                }
            }
            PaneZoom => {
                if let Some(p) = pane {
                    self.send(ClientMsg::ToggleZoom(p));
                }
            }
            FocusLeft => return self.focus_dir(Direction::Left),
            FocusDown => return self.focus_dir(Direction::Down),
            FocusUp => return self.focus_dir(Direction::Up),
            FocusRight => return self.focus_dir(Direction::Right),
            ResizeLeft | ResizeDown | ResizeUp | ResizeRight => {
                let (dir, cells) = match cmd {
                    ResizeLeft => (SplitDir::Horizontal, -1),
                    ResizeRight => (SplitDir::Horizontal, 1),
                    ResizeUp => (SplitDir::Vertical, -1),
                    _ => (SplitDir::Vertical, 1),
                };
                if let Some(p) = pane {
                    self.send(ClientMsg::ResizePane { pane: p, dir, cells });
                }
            }
            TabPrev => self.step_tab(-1),
            TabNext => self.step_tab(1),
            TabMoveLeft => self.shift_tab(-1),
            TabMoveRight => self.shift_tab(1),
            TabSelect(i) => self.select_tab(i as usize),
            ThreadNext => self.cycle_thread(1),
            ThreadPrev => self.cycle_thread(-1),
            ThreadFind => self.overlay = Some(Overlay::Picker(Picker::new())),
            ThreadOpen => {
                if let Some(id) = thread {
                    self.attach(id);
                    self.focus = Focus::Panes;
                }
            }
            ThreadRename => {
                if let Some(s) = thread.and_then(|id| self.threads.get(&id)) {
                    let (id, name) = (s.id, s.name.clone());
                    self.overlay = Some(Overlay::Rename(id, TextBuf::new(&name, false)));
                }
            }
            ThreadKill => {
                if let Some(id) = thread {
                    self.overlay = Some(Overlay::ConfirmKill(id));
                }
            }
            ThreadDone => {
                if let Some(id) = thread {
                    self.toggle_done(id);
                }
            }
            ThreadArchive => {
                if let Some(id) = thread {
                    self.send(ClientMsg::ArchiveThread(id));
                    self.say("archiving...");
                }
            }
            ThreadFoldHelpers => {
                if let Some(id) = thread
                    && !self.folded.remove(&id)
                {
                    self.folded.insert(id);
                }
            }
            DevvmFetch => match thread.and_then(|id| self.threads.get(&id)) {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("fetching the branch from the VM...");
                    self.send(ClientMsg::Fetch(id));
                }
                _ => self.say("fetch works on DevVM threads only"),
            },
            DevvmReview => match thread.and_then(|id| self.threads.get(&id)) {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("reading the diff from the VM...");
                    self.review_pending = Some(id);
                    self.send(ClientMsg::Review(id));
                }
                _ => self.say("review works on DevVM threads only"),
            },
            ScrollUp | ScrollDown => {
                if let Some(p) = pane {
                    let delta = if cmd == ScrollUp { half } else { -half };
                    self.send(ClientMsg::Scroll { pane: p, delta });
                }
            }
            Search => {
                if let Some(p) = pane {
                    self.search = Some(SearchUi { pane: p, buf: TextBuf::new("", false), editing: true });
                }
            }
            SidebarToggle => self.set_sidebar(!self.sidebar_visible),
            SidebarFocus => {
                self.set_sidebar(true);
                self.focus = Focus::Sidebar;
            }
            SidebarDown => self.move_selection(1),
            SidebarUp => self.move_selection(-1),
            SidebarOpen => self.activate_item(self.selected),
            SidebarFold => self.toggle_fold(),
            SidebarLeave => self.focus = Focus::Panes,
            PaletteOpen => self.overlay = Some(Overlay::Palette(overlay::Palette::new())),
            Help => self.overlay = Some(Overlay::Help(0)),
            Quit => return Effect::Quit,
        }
        Effect::None
    }

    /// False for sidebar commands in the full-screen attach mode
    pub fn can_run(&self, cmd: Command) -> bool {
        use Command::*;
        let ide_only = matches!(
            cmd,
            SidebarToggle | SidebarFocus | SidebarDown | SidebarUp | SidebarOpen | SidebarFold | SidebarLeave
        );
        !ide_only || self.mode == Mode::Ide
    }

    /// The command does something useful now, so the palette offers it
    pub fn in_palette(&self, cmd: Command) -> bool {
        use Command::*;
        if !self.can_run(cmd) {
            return false;
        }
        let thread = self.thread();
        let tabs = thread.map_or(0, |s| s.tabs.len());
        match cmd {
            // Row and menu commands, and the palette itself
            PaletteOpen | ThreadOpen | SidebarDown | SidebarUp | SidebarOpen | SidebarFold | SidebarLeave => false,
            DevvmReview | DevvmFetch => thread.is_some_and(|s| s.isolation == Isolation::DevVm),
            ThreadFoldHelpers => self.attached.is_some_and(|id| self.descendants(id) > 0),
            TabSelect(i) => (i as usize) < tabs,
            TabPrev | TabNext | TabMoveLeft | TabMoveRight => tabs > 1,
            ThreadNext | ThreadPrev => self.threads.len() > 1,
            ThreadNew | ThreadFind | SidebarToggle | SidebarFocus | Help | Quit => true,
            _ => thread.is_some(),
        }
    }

    /// Commands of the palette that match the query, best first
    pub fn palette_items(&self, query: &str) -> Vec<Command> {
        let mut v: Vec<(i64, usize, Command)> = Command::ALL
            .iter()
            .enumerate()
            .filter(|(_, c)| self.in_palette(**c))
            .filter_map(|(i, c)| {
                let title = overlay::fuzzy(query, &c.title());
                let id = overlay::fuzzy(query, c.id());
                title.max(id).map(|s| (s, i, *c))
            })
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        v.into_iter().map(|(_, _, c)| c).collect()
    }

    /// The key of a command for the palette: a direct key, else the prefix key and its key
    pub fn key_label(&self, cmd: Command) -> Option<String> {
        if let Some(k) = self.keymap.keys_for(KeyContext::Global, cmd).into_iter().next() {
            return Some(k);
        }
        let k = self.keymap.keys_for(KeyContext::Prefix, cmd).into_iter().next()?;
        Some(format!("{} {k}", self.prefix.label()))
    }
}
