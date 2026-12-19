//! IDE and attach client state and input handling

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{
    Event, KeyCode as CK, KeyEvent as CKE, KeyModifiers as CM, MouseButton as CMB, MouseEvent as CME, MouseEventKind,
};
use ratatui::layout::Rect;
use roboport_core::config::{Config, TabbarPosition};
use roboport_core::layout::{self, Direction};
use roboport_proto::agent::ApprovalInfo;
use roboport_proto::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::commands::Command;
use crate::keys::{KeyContext, KeySpec, Keymap, to_proto};
use crate::overlay::{self, Composer, Field, Menu, MenuItem, MenuTarget, Overlay, Picker};
use crate::screen::PaneScreen;
use crate::textbuf::TextBuf;

mod commands;
mod keys;
mod mouse;
mod overlays;
mod tree;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Ide,
    Attach,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Panes,
    Sidebar,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Project(String),
    Thread(ThreadId),
    More { project: String, count: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Sidebar(usize),
    Pane(PaneId, Rect),
    Tab(usize),
    /// A split line between two panes
    Split {
        first: PaneId,
        second: PaneId,
        vertical: bool,
    },
    /// A button of a popup; it acts like the key (Esc is `\x1b`)
    Key(char),
    /// A row of the thread finder or the command palette
    PickerRow(usize),
    /// A field of the composer
    ComposerField(Field),
    /// The `+` at the end of the tab bar
    NewTab,
    /// The `+` at the right end of a project row; it opens the composer for the project
    ProjectPlus(usize),
    /// A button for the active pane, at the right of the tab bar
    PaneButton(Command),
    /// The free space at the right of the tab bar; the pane buttons show while the pointer is here
    ButtonZone,
    /// The line between the sidebar and the panes
    SidebarEdge,
    /// The strip that shows while the sidebar is hidden
    SidebarHandle,
}

/// A mouse drag that started on a part of the IDE
#[derive(Clone, Copy, Debug)]
pub enum Drag {
    Split {
        first: PaneId,
        second: PaneId,
        vertical: bool,
        last: (u16, u16),
    },
    Sidebar,
    /// A tab that moves to the index `to` when the button goes up; with `alt` it swaps with that tab
    Tab {
        from: usize,
        to: usize,
        swap: bool,
    },
}

/// The scrollback search of a pane
pub struct SearchUi {
    pub pane: PaneId,
    pub buf: TextBuf,
    /// The field takes keys; else `n` and `N` go to the next and previous match
    pub editing: bool,
}

/// Work the event loop must do outside of `App`
pub enum Effect {
    None,
    /// Open $EDITOR on the composer prompt
    Editor,
    Quit,
}

pub struct App {
    pub mode: Mode,
    pub config: Config,
    pub prefix: KeySpec,
    pub keymap: Keymap,
    pub cwd: PathBuf,
    pub tx: UnboundedSender<ClientMsg>,
    /// The threads that the IDE shows: all, or the threads of `scope`
    pub threads: BTreeMap<ThreadId, ThreadInfo>,
    /// Project view: the project that the IDE shows
    pub scope: Option<String>,
    /// Project view: threads of other projects, kept only for notifications
    pub others: BTreeMap<ThreadId, ThreadInfo>,
    /// Project of the thread shown last, kept in the UI state
    pub last_project: Option<String>,
    pub attached: Option<ThreadId>,
    /// Thread to attach once it appears (after create)
    pub pending_attach: Option<ThreadId>,
    pub screens: HashMap<PaneId, PaneScreen>,
    pub images: crate::images::Images,
    pub viewport: Size,
    pub term_size: Size,
    pub sidebar_visible: bool,
    pub sidebar_width: u16,
    /// Write the sidebar state to disk when it changes
    pub persist: bool,
    last_edge_click: Option<Instant>,
    pub focus: Focus,
    pub selected: usize,
    pub expanded: HashSet<String>,
    /// Parent threads with their helper threads folded away
    pub folded: HashSet<ThreadId>,
    /// Projects with their thread rows folded away
    pub folded_projects: HashSet<String>,
    pub prefix_pending: bool,
    /// Thread of a review request that waits for its answer
    pub review_pending: Option<ThreadId>,
    pub search: Option<SearchUi>,
    pub overlay: Option<Overlay>,
    pub message: Option<(String, Instant)>,
    pub hits: Vec<(Rect, Hit)>,
    pub drag: Option<Drag>,
    /// Part of the IDE under the pointer; pane cells do not count
    pub hover: Option<Hit>,
    /// Area of the popup that shows; a click outside it closes simple popups
    pub popup: Option<Rect>,
    /// Link runs of the last frame: x, y, width and URL
    pub links: Vec<(u16, u16, u16, String)>,
    pub term_focused: bool,
    pub notify_body: HashMap<ThreadId, String>,
    /// Threads whose notification the user clicked
    pub clicks: UnboundedSender<ThreadId>,
    pub clicked: Option<tokio::sync::mpsc::UnboundedReceiver<ThreadId>>,
    pub clipboard: Vec<String>,
    pub dirty: bool,
    pub started: Instant,
    /// The attached thread ended (attach mode exits)
    pub ended: bool,
    /// The thread this client runs inside, when nested. Attaching to it would loop
    pub own_thread: Option<ThreadId>,
    /// Requests for more access from DevVMs, oldest first, with the time they showed
    pub approvals: Vec<(ApprovalInfo, Instant)>,
}

/// Keys do nothing for this long after an approval prompt shows
/// Narrowest sidebar the mouse can make
pub const MIN_SIDEBAR: u16 = 15;

pub const APPROVAL_ARM: Duration = Duration::from_secs(1);
/// Text rows of the approval band, without its border
const APPROVAL_MAX_ROWS: u16 = 12;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl App {
    pub fn new(mode: Mode, config: Config, cwd: PathBuf, tx: UnboundedSender<ClientMsg>) -> anyhow::Result<Self> {
        let prefix = KeySpec::parse(&config.ui.prefix).map_err(|e| anyhow::anyhow!("[ui] prefix: {e}"))?;
        let keymap = Keymap::new(&config.keys)?;
        let (clicks, clicked) = tokio::sync::mpsc::unbounded_channel();
        Ok(Self {
            clicks,
            clicked: Some(clicked),
            mode,
            sidebar_visible: mode == Mode::Ide && config.ui.sidebar,
            sidebar_width: config.ui.sidebar_width,
            persist: false,
            last_edge_click: None,
            config,
            prefix,
            keymap,
            cwd,
            tx,
            threads: BTreeMap::new(),
            scope: None,
            others: BTreeMap::new(),
            last_project: None,
            attached: None,
            pending_attach: None,
            screens: HashMap::new(),
            images: Default::default(),
            viewport: Size::default(),
            term_size: Size::default(),
            focus: Focus::Panes,
            selected: 0,
            expanded: HashSet::new(),
            folded: HashSet::new(),
            folded_projects: HashSet::new(),
            prefix_pending: false,
            review_pending: None,
            search: None,
            overlay: None,
            message: None,
            hits: Vec::new(),
            drag: None,
            hover: None,
            popup: None,
            links: Vec::new(),
            term_focused: true,
            notify_body: HashMap::new(),
            clipboard: Vec::new(),
            dirty: true,
            started: Instant::now(),
            ended: false,
            own_thread: std::env::var("ROBOPORT_THREAD").ok().and_then(|v| v.parse().ok()),
            approvals: Vec::new(),
        })
    }

    pub fn send(&self, msg: ClientMsg) {
        let _ = self.tx.send(msg);
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
        self.dirty = true;
    }

    pub fn thread(&self) -> Option<&ThreadInfo> {
        self.attached.and_then(|id| self.threads.get(&id))
    }

    /// Title for the outer terminal: waiting count and the title of the active pane
    pub fn title(&self) -> String {
        let waiting = self.threads.values().filter(|s| s.status.is_waiting()).count();
        let mut t = String::from("roboport");
        if let Some(p) = &self.scope {
            t.push_str(&format!(": {p}"));
        }
        if waiting > 0 {
            t.push_str(&format!(" ({waiting} waiting)"));
        }
        let pane = self.thread().and_then(|s| s.active_tab()).and_then(|tab| {
            tab.panes.iter().find(|p| p.id == tab.active_pane).and_then(|p| roboport_proto::title_topic(&p.title))
        });
        if let Some(topic) = pane {
            let topic = clean_title(topic);
            if !topic.is_empty() {
                t.push_str(" - ");
                t.push_str(&topic);
            }
        }
        t
    }

    pub fn active_pane(&self) -> Option<PaneId> {
        self.thread()?.active_tab().map(|t| t.active_pane)
    }

    // ---- layout ----

    /// Areas of the screen: sidebar, tab bar, panes, status line
    pub fn areas(&self, full: Rect) -> Areas {
        let mut full = full;
        let mut approval = None;
        // The band takes rows from all other areas, so no pane can draw there
        if let Some((a, _)) = self.approvals.first() {
            let rows = approval_rows(a, full.width.saturating_sub(2)).min(APPROVAL_MAX_ROWS) + 2;
            let h = rows.min(full.height.saturating_sub(3));
            approval = Some(Rect::new(full.x, full.y + full.height - h, full.width, h));
            full.height -= h;
        }
        let mut main = full;
        let mut sidebar = None;
        let mut handle = None;
        if !self.sidebar_visible && self.mode == Mode::Ide && self.config.ui.mouse && main.width > 20 {
            handle = Some(Rect::new(main.x, main.y, 1, main.height));
            main.x += 1;
            main.width -= 1;
        }
        if self.sidebar_visible && main.width > self.sidebar_width + 20 {
            let w = self.sidebar_width;
            sidebar = Some(Rect::new(main.x, main.y, w, main.height));
            main.x += w + 1;
            main.width -= w + 1;
        }
        let mut tabbar = None;
        let zoomed = |s: &ThreadInfo| s.active_tab().is_some_and(|t| t.zoomed.is_some());
        let bar = |s: &ThreadInfo| self.config.ui.mouse || s.tabs.len() > 1 || zoomed(s);
        if self.thread().is_some_and(bar) && main.height > 2 {
            if self.config.ui.tabbar_position == TabbarPosition::Bottom {
                tabbar = Some(Rect::new(main.x, main.y + main.height - 1, main.width, 1));
            } else {
                tabbar = Some(Rect::new(main.x, main.y, main.width, 1));
                main.y += 1;
            }
            main.height -= 1;
        }
        Areas { sidebar, handle, tabbar, panes: main, approval }
    }

    /// Tell the runner the pane area size when it changes
    pub fn sync_viewport(&mut self) {
        let full = Rect::new(0, 0, self.term_size.cols, self.term_size.rows);
        let p = self.areas(full).panes;
        let vp = Size::new(p.width, p.height);
        if vp != self.viewport {
            self.viewport = vp;
            if self.attached.is_some() {
                self.send(ClientMsg::Resize { viewport: vp });
            }
        }
    }

    pub fn attach(&mut self, id: ThreadId) {
        if self.attached == Some(id) {
            return;
        }
        if self.own_thread == Some(id) {
            self.say("this client runs inside that thread, it cannot show itself");
            return;
        }
        self.attached = Some(id);
        self.screens.clear();
        self.remember_project(id);
        // Viewport depends on the tab bar, which depends on the thread
        let full = Rect::new(0, 0, self.term_size.cols, self.term_size.rows);
        let p = self.areas(full).panes;
        self.viewport = Size::new(p.width, p.height);
        self.send(ClientMsg::Attach { thread: id, viewport: self.viewport });
        if let Some(i) = self.items().iter().position(|it| *it == Item::Thread(id)) {
            self.selected = i;
        }
        self.dirty = true;
    }

    /// Blocks of cells that show an image now; none while a popup can cover the panes
    pub fn image_spots(&self) -> Vec<crate::images::Spot> {
        if self.overlay.is_some() || self.prefix_pending || !self.approvals.is_empty() {
            return Vec::new();
        }
        let panes: Vec<(PaneId, Rect)> = self
            .hits
            .iter()
            .filter_map(|(_, h)| if let Hit::Pane(id, r) = h { Some((*id, *r)) } else { None })
            .collect();
        self.images.spots(&self.screens, &panes)
    }

    // ---- server messages ----

    pub fn on_server(&mut self, msg: ServerMsg) {
        self.dirty = true;
        match msg {
            ServerMsg::Approval(info) => {
                if self.mode == Mode::Ide && !self.approvals.iter().any(|(a, _)| a.id == info.id) {
                    self.approvals.push((info, Instant::now()));
                    self.prefix_pending = false;
                    self.sync_viewport();
                }
            }
            ServerMsg::ApprovalDone(id) => {
                self.approvals.retain(|(a, _)| a.id != id);
                self.sync_viewport();
            }
            ServerMsg::Threads(list) => {
                let (shown, others): (Vec<_>, Vec<_>) = list.into_iter().partition(|s| self.in_scope(s));
                self.threads = shown.into_iter().map(|s| (s.id, s)).collect();
                self.others = others.into_iter().map(|s| (s.id, s)).collect();
                if self.attached.is_none_or(|a| !self.threads.contains_key(&a))
                    && self.mode == Mode::Ide
                    && let Some(s) = self.most_recent()
                {
                    let id = s.id;
                    self.attach(id);
                }
            }
            ServerMsg::ThreadUpdated(info) if !self.in_scope(&info) => {
                let id = info.id;
                let old = self.others.insert(id, info);
                if self.others[&id].status.is_waiting() && old.as_ref().is_none_or(|o| !o.status.is_waiting()) {
                    self.notify(id);
                }
                self.notify_done(id, old.as_ref());
            }
            ServerMsg::ThreadUpdated(info) => {
                let id = info.id;
                let old = self.threads.insert(id, info);
                let became_waiting =
                    self.threads[&id].status.is_waiting() && old.as_ref().is_none_or(|o| !o.status.is_waiting());
                if became_waiting && (Some(id) != self.attached || !self.term_focused) {
                    self.notify(id);
                }
                if Some(id) != self.attached || !self.term_focused {
                    self.notify_done(id, old.as_ref());
                }
                if self.pending_attach == Some(id) {
                    self.pending_attach = None;
                    self.attach(id);
                }
                if Some(id) == self.attached {
                    self.sync_viewport();
                }
            }
            ServerMsg::ThreadRemoved(id) => {
                self.threads.remove(&id);
                self.others.remove(&id);
                // A new runner can give this id to another thread
                self.folded.remove(&id);
                if self.attached == Some(id) {
                    self.thread_gone();
                }
            }
            ServerMsg::Detached => self.thread_gone(),
            ServerMsg::Created(id) => {
                if self.threads.contains_key(&id) {
                    self.attach(id);
                } else {
                    self.pending_attach = Some(id);
                }
            }
            ServerMsg::ImageData(d) => self.images.on_data(&d),
            ServerMsg::Placements { pane, list } => self.images.on_placements(pane, list),
            ServerMsg::ImageDrop(ids) => self.images.on_drop(&ids),
            ServerMsg::PaneUpdate(u) => self.screens.entry(u.pane).or_default().apply(u),
            ServerMsg::Notify { thread, title, body, .. } => {
                let text = if body.trim().is_empty() { title } else { body };
                if !text.trim().is_empty() {
                    self.notify_body.insert(thread, text);
                }
            }
            ServerMsg::SetClipboard(text) => {
                self.say(format!("copied {} characters", text.chars().count()));
                self.clipboard.push(text);
            }
            ServerMsg::Error(e) => {
                if let Some(Overlay::Composer(c)) = &mut self.overlay {
                    c.error = Some(e);
                } else {
                    self.say(format!("error: {e}"));
                }
            }
            ServerMsg::Fetched(msg) => self.say(format!("fetched {msg}")),
            ServerMsg::Reviewed(r) => {
                // A late answer without a request is ignored
                if let Some(id) = self.review_pending.take() {
                    self.overlay = Some(Overlay::Review(Box::new(overlay::ReviewView::new(id, r))));
                    self.dirty = true;
                }
            }
            ServerMsg::Saved(list) => match (&self.overlay, list.is_empty()) {
                (Some(Overlay::Saved(_)), true) => self.overlay = None,
                (Some(Overlay::Saved(_)), false) => self.overlay = Some(Overlay::Saved(list)),
                (None, false) if self.mode == Mode::Ide => self.overlay = Some(Overlay::Saved(list)),
                _ => {}
            },
            ServerMsg::Archived(id) => self.say(format!("archived as record {id}")),
            ServerMsg::Hello { .. } | ServerMsg::Pong | ServerMsg::Captured(_) | ServerMsg::Archive(_) => {}
        }
    }

    fn thread_gone(&mut self) {
        self.attached = None;
        self.screens.clear();
        if self.mode == Mode::Attach {
            self.ended = true;
            return;
        }
        if let Some(s) = self.most_recent() {
            let id = s.id;
            self.attach(id);
        }
    }

    /// Project view: true for a thread of the shown project. The full IDE shows all threads
    pub fn in_scope(&self, s: &ThreadInfo) -> bool {
        self.scope.as_deref().is_none_or(|p| s.project_key() == p)
    }

    /// A thread that the IDE shows, or a thread of another project in the project view
    pub fn any_thread(&self, id: ThreadId) -> Option<&ThreadInfo> {
        self.threads.get(&id).or_else(|| self.others.get(&id))
    }

    /// The IDE showed a thread: keep its project for `roboport project`
    fn remember_project(&mut self, id: ThreadId) {
        if self.mode != Mode::Ide {
            return;
        }
        let Some(p) = self.threads.get(&id).map(|s| s.project_key().to_owned()) else { return };
        if self.last_project.as_deref() != Some(&p) {
            self.last_project = Some(p);
            self.save_ui_state();
        }
    }

    fn most_recent(&self) -> Option<&ThreadInfo> {
        self.threads.values().filter(|s| Some(s.id) != self.own_thread).max_by_key(|s| s.last_activity)
    }

    fn notify(&mut self, id: ThreadId) {
        if !self.config.ui.notifications {
            return;
        }
        let Some(s) = self.any_thread(id).cloned() else {
            return;
        };
        let reason = match s.status {
            AgentStatus::Question => "asks a question",
            AgentStatus::Plan => "wants you to approve a plan",
            AgentStatus::Permission => "needs a permission decision",
            _ => "needs your input",
        };
        let stored = self.notify_body.remove(&id);
        // The program text is only useful when no hook gave the reason
        let body =
            if s.status == AgentStatus::Waiting { stored.unwrap_or_else(|| reason.into()) } else { reason.into() };
        let title = format!("roboport: {}", s.name);
        self.say(format!("{} {reason}", s.name));
        let clicks = self.clicks.clone();
        if !cfg!(test) {
            roboport_core::notify::send_clickable(&title, &body, move || {
                let _ = clicks.send(id);
            });
        }
    }

    /// The user clicked a notification, show its thread
    pub fn on_notify_click(&mut self, id: ThreadId) {
        if let Some(s) = self.others.get(&id) {
            let text = format!("thread {} is in project {}", s.name, s.project_key());
            self.say(text);
            return;
        }
        if self.mode == Mode::Ide && self.threads.contains_key(&id) {
            self.attach(id);
            self.dirty = true;
        }
    }

    pub fn set_sidebar(&mut self, visible: bool) {
        self.sidebar_visible = visible;
        if !visible {
            self.focus = Focus::Panes;
        }
        self.sync_viewport();
        self.save_ui_state();
    }

    pub fn save_ui_state(&mut self) {
        if !self.persist {
            return;
        }
        let state = roboport_core::ui_state::UiState {
            sidebar_width: Some(self.sidebar_width),
            sidebar_visible: Some(self.sidebar_visible),
            last_project: self.last_project.clone(),
        };
        if let Err(e) = state.save() {
            self.say(format!("cannot save the sidebar state: {e}"));
            self.persist = false;
        }
    }

    /// Read the saved sidebar state; the config gives the defaults
    pub fn load_ui_state(&mut self) {
        let st = roboport_core::ui_state::UiState::load();
        if let Some(w) = st.sidebar_width {
            self.sidebar_width = w.clamp(MIN_SIDEBAR, 120);
        }
        if let (Some(v), Mode::Ide) = (st.sidebar_visible, self.mode) {
            self.sidebar_visible = v;
        }
        self.last_project = st.last_project;
        self.persist = true;
    }

    /// Something animates (spinner, start screen drones) or a message must expire
    pub fn needs_tick(&self) -> bool {
        self.thread().is_none()
            || self.threads.values().any(|s| s.status == AgentStatus::Working)
            || self.message.is_some()
            || self.approvals.first().is_some_and(|(_, t)| t.elapsed() < APPROVAL_ARM * 2)
    }

    pub fn tick(&mut self) {
        if let Some((_, t)) = &self.message
            && t.elapsed() > Duration::from_secs(4)
        {
            self.message = None;
        }
        self.dirty = true;
    }
}

pub struct Areas {
    pub sidebar: Option<Rect>,
    /// A thin strip with a button that shows the hidden sidebar
    pub handle: Option<Rect>,
    pub tabbar: Option<Rect>,
    pub panes: Rect,
    /// The approval prompt, outside all pane areas
    pub approval: Option<Rect>,
}

/// The text lines of an approval band: title, the runner lines, the key hint
/// A pane title is safe for an OSC sequence: no control characters, at most 60 characters
fn clean_title(s: &str) -> String {
    const MAX: usize = 60;
    let s: String = roboport_proto::text::clean_inline(s);
    let s = s.trim();
    if s.chars().count() <= MAX {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX - 3).collect();
    out.push_str("...");
    out
}

pub fn approval_text(a: &ApprovalInfo) -> Vec<(bool, String)> {
    let mut v = vec![(false, a.title.clone())];
    v.extend(a.lines.iter().map(|l| (l.wider, l.text.clone())));
    v.push((false, "y: approve   n or Esc: deny".into()));
    v
}

/// Rows of the band text when it wraps at `width`
pub fn approval_rows(a: &ApprovalInfo, width: u16) -> u16 {
    let w = width.max(10) as usize;
    approval_text(a)
        .iter()
        .map(|(_, t)| unicode_width::UnicodeWidthStr::width(t.as_str()).max(1).div_ceil(w) as u16)
        .sum()
}

/// The runner closes a connection that sends a frame over 16 MiB, so a huge paste is cut
const MAX_PASTE: usize = 1024 * 1024;

fn cap_paste(mut text: String) -> String {
    if text.len() > MAX_PASTE {
        let mut end = MAX_PASTE;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests;
