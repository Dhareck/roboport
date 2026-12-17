//! IDE and attach client state and input handling

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{
    Event, KeyCode as CK, KeyEvent as CKE, KeyModifiers as CM, MouseButton as CMB, MouseEvent as CME, MouseEventKind,
};
use ratatui::layout::Rect;
use roboport_core::config::Config;
use roboport_core::layout::{self, Direction};
use roboport_proto::agent::ApprovalInfo;
use roboport_proto::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::keys::{KeySpec, to_proto};
use crate::overlay::{self, Composer, Field, Menu, Overlay, Picker};
use crate::screen::PaneScreen;
use crate::textbuf::TextBuf;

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
    Session(SessionId),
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
    /// A row of the session finder
    PickerRow(usize),
    /// A field of the composer
    ComposerField(Field),
    /// The `+` at the end of the tab bar
    NewTab,
    /// A button for the active pane, at the right of the tab bar
    PaneButton(PaneAction),
    /// The free space at the right of the tab bar; the pane buttons show while the pointer is here
    ButtonZone,
    /// The line between the sidebar and the panes
    SidebarEdge,
    /// The strip that shows while the sidebar is hidden
    SidebarHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneAction {
    SplitRight,
    SplitDown,
    Zoom,
    Close,
}

/// A mouse drag that started on a part of the IDE
#[derive(Clone, Copy, Debug)]
pub enum Drag {
    Split { first: PaneId, second: PaneId, vertical: bool, last: (u16, u16) },
    Sidebar,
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
    pub cwd: PathBuf,
    pub tx: UnboundedSender<ClientMsg>,
    pub sessions: BTreeMap<SessionId, SessionInfo>,
    pub attached: Option<SessionId>,
    /// Session to attach once it appears (after create)
    pub pending_attach: Option<SessionId>,
    pub screens: HashMap<PaneId, PaneScreen>,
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
    /// Parent sessions with their helper sessions folded away
    pub folded: HashSet<SessionId>,
    pub prefix_pending: bool,
    /// Session of a review request that waits for its answer
    pub review_pending: Option<SessionId>,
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
    pub notify_body: HashMap<SessionId, String>,
    /// Sessions whose notification the user clicked
    pub clicks: UnboundedSender<SessionId>,
    pub clicked: Option<tokio::sync::mpsc::UnboundedReceiver<SessionId>>,
    pub clipboard: Vec<String>,
    pub dirty: bool,
    pub started: Instant,
    /// The attached session ended (attach mode exits)
    pub ended: bool,
    /// The session this client runs inside, when nested. Attaching to it would loop
    pub own_session: Option<SessionId>,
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
        let prefix = KeySpec::parse(&config.ui.prefix)?;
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
            cwd,
            tx,
            sessions: BTreeMap::new(),
            attached: None,
            pending_attach: None,
            screens: HashMap::new(),
            viewport: Size::default(),
            term_size: Size::default(),
            focus: Focus::Panes,
            selected: 0,
            expanded: HashSet::new(),
            folded: HashSet::new(),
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
            own_session: std::env::var("ROBOPORT_SESSION").ok().and_then(|v| v.parse().ok()),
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

    pub fn session(&self) -> Option<&SessionInfo> {
        self.attached.and_then(|id| self.sessions.get(&id))
    }

    /// Title for the outer terminal: waiting count and the title of the active pane
    pub fn title(&self) -> String {
        let waiting = self.sessions.values().filter(|s| s.status.is_waiting()).count();
        let mut t = String::from("roboport");
        if waiting > 0 {
            t.push_str(&format!(" ({waiting} waiting)"));
        }
        let pane = self.session().and_then(|s| s.active_tab()).and_then(|tab| {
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
        self.session()?.active_tab().map(|t| t.active_pane)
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
        let zoomed = |s: &SessionInfo| s.active_tab().is_some_and(|t| t.zoomed.is_some());
        let bar = |s: &SessionInfo| self.config.ui.mouse || s.tabs.len() > 1 || zoomed(s);
        if self.session().is_some_and(bar) && main.height > 2 {
            tabbar = Some(Rect::new(main.x, main.y, main.width, 1));
            main.y += 1;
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

    pub fn attach(&mut self, id: SessionId) {
        if self.attached == Some(id) {
            return;
        }
        if self.own_session == Some(id) {
            self.say("this client runs inside that session, it cannot show itself");
            return;
        }
        self.attached = Some(id);
        self.screens.clear();
        // Viewport depends on the tab bar, which depends on the session
        let full = Rect::new(0, 0, self.term_size.cols, self.term_size.rows);
        let p = self.areas(full).panes;
        self.viewport = Size::new(p.width, p.height);
        self.send(ClientMsg::Attach { session: id, viewport: self.viewport });
        if let Some(i) = self.items().iter().position(|it| *it == Item::Session(id)) {
            self.selected = i;
        }
        self.dirty = true;
    }

    // ---- sidebar ----

    /// A session that rests goes into the "N more..." line: at once when it is done, else after a wait
    fn quiet(&self, s: &SessionInfo) -> bool {
        Some(s.id) != self.attached
            && matches!(s.status, AgentStatus::Idle | AgentStatus::Exited)
            && (s.done.is_some() || now().saturating_sub(s.last_activity) > self.config.ui.collapse_idle_after)
    }

    /// Text for the footer when the sidebar row of a session is selected: why roboport would not archive it, or the recap of the agent
    pub fn selected_note(&self) -> Option<String> {
        if self.focus != Focus::Sidebar {
            return None;
        }
        let Some(Item::Session(id)) = self.items().get(self.selected).cloned() else { return None };
        let s = self.sessions.get(&id)?;
        if let Some(why) = &s.archive_hold {
            return Some(format!("not archived: {why}"));
        }
        s.done_recap.as_ref().filter(|_| s.done.is_some()).map(|r| format!("done: {r}"))
    }

    /// Marks the session as done, or removes the mark of the user or of roboport.
    /// A mark of the agent is only a hint, so the key confirms it
    fn toggle_done(&mut self, id: SessionId) {
        let Some(s) = self.sessions.get(&id) else { return };
        let remove = matches!(s.done, Some(DoneBy::User | DoneBy::Fetch));
        self.send(ClientMsg::MarkDone { session: id, done: !remove, hint: false, recap: None });
        self.say(if remove { "done mark removed" } else { "marked done" });
    }

    /// Title and text of the notification for a new recap of an agent; None when there is nothing new
    pub fn done_notice(&self, id: SessionId, old: Option<&SessionInfo>) -> Option<(String, String)> {
        let s = self.sessions.get(&id)?;
        let new = s.done_recap.as_deref().filter(|_| s.done == Some(DoneBy::Agent))?;
        if old.and_then(|o| o.done_recap.as_deref()) == Some(new) {
            return None;
        }
        Some((format!("roboport: {}", s.name), new.to_owned()))
    }

    fn notify_done(&mut self, id: SessionId, old: Option<&SessionInfo>) {
        if !self.config.ui.notifications {
            return;
        }
        let Some((title, body)) = self.done_notice(id, old) else { return };
        self.say(format!("{title}: {body}"));
        let clicks = self.clicks.clone();
        // A test must never show a notification on the desktop of the developer
        if !cfg!(test) {
            roboport_core::notify::send_clickable(&title, &body, move || {
                let _ = clicks.send(id);
            });
        }
    }

    pub fn items(&self) -> Vec<Item> {
        self.tree_items().into_iter().map(|(it, _)| it).collect()
    }

    /// Helper sessions of a session, by id; a helper whose parent is gone has no parent here
    fn children(&self) -> BTreeMap<SessionId, Vec<SessionId>> {
        let mut map: BTreeMap<SessionId, Vec<SessionId>> = BTreeMap::new();
        for s in self.sessions.values() {
            if let Some(p) = s.parent.filter(|p| self.sessions.contains_key(p)) {
                map.entry(p).or_default().push(s.id);
            }
        }
        map
    }

    fn is_root(&self, s: &SessionInfo) -> bool {
        s.parent.is_none_or(|p| !self.sessions.contains_key(&p))
    }

    /// Number of helper sessions under a session, at all depths
    pub fn descendants(&self, id: SessionId) -> usize {
        roboport_proto::with_helpers(id, self.sessions.values().map(|s| (s.id, s.parent))).len() - 1
    }

    /// Sidebar rows with the tree lines in front of each session
    pub fn tree_items(&self) -> Vec<(Item, String)> {
        let kids = self.children();
        let mut groups: BTreeMap<String, Vec<&SessionInfo>> = BTreeMap::new();
        for s in self.sessions.values().filter(|s| self.is_root(s)) {
            groups.entry(s.project.clone().unwrap_or_else(|| "~".into())).or_default().push(s);
        }
        let mut out = Vec::new();
        for (project, list) in groups {
            out.push((Item::Project(project.clone()), String::new()));
            let expanded = self.expanded.contains(&project);
            // A tree is quiet only if every session in the tree is quiet
            let (shown, hidden): (Vec<_>, Vec<_>) =
                list.into_iter().partition(|s| expanded || !self.tree_quiet(s.id, &kids));
            let n = shown.len();
            for (i, s) in shown.into_iter().enumerate() {
                let last = i + 1 == n && hidden.is_empty();
                self.push_tree(&mut out, s.id, "", last, &kids);
            }
            if !hidden.is_empty() {
                out.push((Item::More { project, count: hidden.len() }, "└ ".into()));
            }
        }
        out
    }

    fn push_tree(
        &self,
        out: &mut Vec<(Item, String)>,
        id: SessionId,
        lead: &str,
        last: bool,
        kids: &BTreeMap<SessionId, Vec<SessionId>>,
    ) {
        out.push((Item::Session(id), format!("{lead}{}", if last { "└ " } else { "├ " })));
        if self.folded.contains(&id) {
            return;
        }
        let next = format!("{lead}{}", if last { "  " } else { "│ " });
        let list = kids.get(&id).map(Vec::as_slice).unwrap_or_default();
        for (i, &c) in list.iter().enumerate() {
            self.push_tree(out, c, &next, i + 1 == list.len(), kids);
        }
    }

    fn tree_quiet(&self, id: SessionId, kids: &BTreeMap<SessionId, Vec<SessionId>>) -> bool {
        self.sessions.get(&id).is_some_and(|s| self.quiet(s))
            && kids.get(&id).into_iter().flatten().all(|&c| self.tree_quiet(c, kids))
    }

    /// Sessions in sidebar order, including collapsed and folded ones
    fn ordered_sessions(&self) -> Vec<SessionId> {
        let kids = self.children();
        let mut roots: Vec<&SessionInfo> = self.sessions.values().filter(|s| self.is_root(s)).collect();
        roots.sort_by(|a, b| a.project.cmp(&b.project).then(a.id.cmp(&b.id)));
        let mut out = Vec::new();
        let mut stack: Vec<SessionId> = roots.iter().rev().map(|s| s.id).collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(kids.get(&id).into_iter().flatten().rev());
        }
        out
    }

    fn toggle_fold(&mut self) {
        if let Some(Item::Session(id)) = self.items().get(self.selected).cloned()
            && self.descendants(id) > 0
            && !self.folded.remove(&id)
        {
            self.folded.insert(id);
        }
    }

    fn cycle_session(&mut self, delta: isize) {
        let order = self.ordered_sessions();
        if order.is_empty() {
            return;
        }
        let cur = self.attached.and_then(|a| order.iter().position(|&s| s == a)).unwrap_or(0) as isize;
        let next = order[((cur + delta).rem_euclid(order.len() as isize)) as usize];
        self.attach(next);
    }

    fn move_selection(&mut self, delta: isize) {
        let items = self.items();
        let selectable: Vec<usize> =
            items.iter().enumerate().filter(|(_, it)| !matches!(it, Item::Project(_))).map(|(i, _)| i).collect();
        if selectable.is_empty() {
            return;
        }
        let cur = selectable.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        let n = selectable.len() as isize;
        self.selected = selectable[((cur + delta).clamp(0, n - 1)) as usize];
    }

    fn activate_item(&mut self, idx: usize) {
        match self.items().get(idx).cloned() {
            Some(Item::Session(id)) => {
                self.selected = idx;
                self.attach(id);
                self.focus = Focus::Panes;
            }
            Some(Item::More { project, .. }) => {
                self.expanded.insert(project);
            }
            Some(Item::Project(p)) if !self.expanded.remove(&p) => {
                self.expanded.insert(p);
            }
            Some(Item::Project(_)) => {}
            None => {}
        }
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
            ServerMsg::Sessions(list) => {
                self.sessions = list.into_iter().map(|s| (s.id, s)).collect();
                if self.attached.is_none_or(|a| !self.sessions.contains_key(&a))
                    && self.mode == Mode::Ide
                    && let Some(s) = self.most_recent()
                {
                    let id = s.id;
                    self.attach(id);
                }
            }
            ServerMsg::SessionUpdated(info) => {
                let id = info.id;
                let old = self.sessions.insert(id, info);
                let became_waiting =
                    self.sessions[&id].status.is_waiting() && old.as_ref().is_none_or(|o| !o.status.is_waiting());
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
            ServerMsg::SessionRemoved(id) => {
                self.sessions.remove(&id);
                // A new runner can give this id to another session
                self.folded.remove(&id);
                if self.attached == Some(id) {
                    self.session_gone();
                }
            }
            ServerMsg::Detached => self.session_gone(),
            ServerMsg::Created(id) => {
                if self.sessions.contains_key(&id) {
                    self.attach(id);
                } else {
                    self.pending_attach = Some(id);
                }
            }
            ServerMsg::PaneUpdate(u) => self.screens.entry(u.pane).or_default().apply(u),
            ServerMsg::Notify { session, title, body, .. } => {
                let text = if body.trim().is_empty() { title } else { body };
                if !text.trim().is_empty() {
                    self.notify_body.insert(session, text);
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
            ServerMsg::Hello { .. } | ServerMsg::Pong | ServerMsg::Captured(_) | ServerMsg::Archive(_) => {}
        }
    }

    fn session_gone(&mut self) {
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

    fn most_recent(&self) -> Option<&SessionInfo> {
        self.sessions.values().filter(|s| Some(s.id) != self.own_session).max_by_key(|s| s.last_activity)
    }

    fn notify(&mut self, id: SessionId) {
        if !self.config.ui.notifications {
            return;
        }
        let Some(s) = self.sessions.get(&id) else {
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

    /// The user clicked a notification, show its session
    pub fn on_notify_click(&mut self, id: SessionId) {
        if self.mode == Mode::Ide && self.sessions.contains_key(&id) {
            self.attach(id);
            self.dirty = true;
        }
    }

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
    fn approval_key(&mut self, k: CKE) -> Effect {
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

    fn on_key(&mut self, k: CKE) -> Effect {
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
                    self.cycle_session(1);
                    return Effect::None;
                }
                CK::Char('p') => {
                    self.cycle_session(-1);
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
            && self.session().is_some_and(|s| s.isolation == Isolation::DevVm)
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
    fn end_search(&mut self) {
        if let Some(s) = self.search.take()
            && self.screens.contains_key(&s.pane)
        {
            self.send(ClientMsg::SearchEnd(s.pane));
        }
    }

    fn send_query(&mut self) {
        if let Some(s) = &self.search {
            let (pane, query) = (s.pane, s.buf.text.clone());
            self.send(ClientMsg::Search { pane, query });
        }
    }

    fn search_key(&mut self, k: CKE) -> Effect {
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

    fn sidebar_key(&mut self, k: CKE) -> Effect {
        match k.code {
            CK::Char('j') | CK::Down => self.move_selection(1),
            CK::Char('k') | CK::Up => self.move_selection(-1),
            CK::Enter | CK::Char('o') => self.activate_item(self.selected),
            CK::Char(' ') | CK::Tab => self.toggle_fold(),
            CK::Char('l') | CK::Esc | CK::Right => self.focus = Focus::Panes,
            CK::Char('x') | CK::Char('d') => {
                if let Some(Item::Session(id)) = self.items().get(self.selected) {
                    self.overlay = Some(Overlay::ConfirmKill(*id));
                }
            }
            CK::Char('D') => {
                if let Some(Item::Session(id)) = self.items().get(self.selected).cloned() {
                    self.toggle_done(id);
                }
            }
            CK::Char('r') => {
                if let Some(Item::Session(id)) = self.items().get(self.selected)
                    && let Some(s) = self.sessions.get(id)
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

    fn focus_dir(&mut self, dir: Direction) -> Effect {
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
        let Some(s) = self.session() else {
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

    fn focus_pane(&mut self, pane: PaneId) {
        let Some(id) = self.attached else { return };
        let old = self.active_pane();
        if old == Some(pane) {
            return;
        }
        if let Some(s) = self.sessions.get_mut(&id)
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

    fn select_tab(&mut self, index: usize) {
        if let Some(id) = self.attached {
            self.send(ClientMsg::SelectTab { session: id, index });
        }
    }

    pub fn open_composer(&mut self) {
        let dir = self.session().map(|s| s.cwd.clone()).unwrap_or_else(|| self.cwd.clone());
        self.overlay = Some(Overlay::Composer(Box::new(Composer::new(&self.config, &dir))));
    }

    /// The which-key entries: (key, label)
    pub fn prefix_menu(&self) -> Vec<(&'static str, &'static str)> {
        let mut v = vec![
            ("c", "new session"),
            ("t", "new tab"),
            ("v", "split right"),
            ("s", "split down"),
            ("x", "close pane"),
            ("z", "zoom pane"),
            ("h/j/k/l", "focus pane"),
            ("H/J/K/L", "resize pane (repeats)"),
            ("[ / ]", "prev/next tab"),
            ("n / p", "next/prev session"),
            ("f", "find session"),
            ("r", "rename session"),
            ("X", "kill session"),
            ("D", "mark session done, or undo"),
            ("G", "review DevVM branch (diff), then fetch"),
            ("g", "fetch DevVM branch into your repo"),
            ("PgUp/PgDn", "scroll"),
            ("/", "search scrollback"),
        ];
        if self.mode == Mode::Ide {
            v.push(("b", "toggle sidebar"));
            v.push(("e", "focus sidebar"));
            v.push(("q", "quit (sessions keep running)"));
        } else {
            v.push(("d", "detach"));
        }
        v.push(("?", "help"));
        v
    }

    fn prefix_action(&mut self, k: CKE) -> Effect {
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
                    self.send(ClientMsg::NewTab { session: id, command: None });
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
            CK::Char('g') => match self.session() {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("fetching the branch from the VM...");
                    self.send(ClientMsg::Fetch(id));
                }
                _ => self.say("fetch works on DevVM sessions only"),
            },
            CK::Char('G') => match self.session() {
                Some(s) if s.isolation == Isolation::DevVm => {
                    let id = s.id;
                    self.say("reading the diff from the VM...");
                    self.review_pending = Some(id);
                    self.send(ClientMsg::Review(id));
                }
                _ => self.say("review works on DevVM sessions only"),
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
            CK::Char(c @ '1'..='9') => self.select_tab(c as usize - '1' as usize),
            CK::Char('n') => self.cycle_session(1),
            CK::Char('p') => self.cycle_session(-1),
            CK::Char('f') | CK::Char('w') => self.overlay = Some(Overlay::Picker(Picker::new())),
            CK::Char('r') => {
                if let Some(s) = self.session() {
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

    fn step_tab(&mut self, delta: isize) {
        if let Some(s) = self.session() {
            let n = s.tabs.len() as isize;
            if n > 0 {
                let i = ((s.active_tab as isize + delta).rem_euclid(n)) as usize;
                self.select_tab(i);
            }
        }
    }

    fn overlay_key(&mut self, k: CKE) -> Effect {
        let ctrl = k.modifiers.contains(CM::CONTROL);
        let Some(ov) = self.overlay.take() else {
            return Effect::None;
        };
        if k.code == CK::Esc || (ctrl && k.code == CK::Char('c')) {
            return Effect::None;
        }
        match ov {
            Overlay::Help => {}
            Overlay::Review(mut v) => {
                let page = 15;
                match k.code {
                    CK::Enter => {
                        self.say("fetching the branch from the VM...");
                        self.send(ClientMsg::Fetch(v.session));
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
                let pick = match k.code {
                    CK::Down | CK::Char('j') => {
                        menu.selected = (menu.selected + 1).min(n - 1);
                        None
                    }
                    CK::Up | CK::Char('k') => {
                        menu.selected = menu.selected.saturating_sub(1);
                        None
                    }
                    CK::Enter => Some(menu.items[menu.selected].1),
                    CK::Char(c) if menu.items.iter().any(|(_, key)| *key == c) => Some(c),
                    _ => None,
                };
                let Some(pick) = pick else {
                    self.overlay = Some(Overlay::Menu(menu));
                    return Effect::None;
                };
                let id = menu.id;
                match pick {
                    'o' => {
                        self.attach(id);
                        self.focus = Focus::Panes;
                    }
                    'r' => {
                        let name = self.sessions.get(&id).map(|s| s.name.clone()).unwrap_or_default();
                        self.overlay = Some(Overlay::Rename(id, TextBuf::new(&name, false)));
                    }
                    'x' => self.overlay = Some(Overlay::ConfirmKill(id)),
                    _ => {
                        if !self.folded.remove(&id) {
                            self.folded.insert(id);
                        }
                    }
                }
            }
            Overlay::ConfirmKill(id) => match k.code {
                CK::Char('y') | CK::Char('Y') => self.send(ClientMsg::KillSession { id, with_helpers: false }),
                CK::Char('a') | CK::Char('A') if self.descendants(id) > 0 => {
                    self.send(ClientMsg::KillSession { id, with_helpers: true });
                }
                _ => {}
            },
            Overlay::Saved(list) => match k.code {
                CK::Char('r') | CK::Char('R') => self.send(ClientMsg::RestoreSaved { ids: Vec::new() }),
                CK::Char('d') | CK::Char('D') => self.send(ClientMsg::DismissSaved),
                _ => self.overlay = Some(Overlay::Saved(list)),
            },
            Overlay::Rename(id, mut buf) => {
                if k.code == CK::Enter {
                    self.send(ClientMsg::RenameSession { id, name: buf.text.clone() });
                } else {
                    buf.key(&k);
                    self.overlay = Some(Overlay::Rename(id, buf));
                }
            }
            Overlay::Picker(mut p) => {
                let n = overlay::filter(self.sessions.values(), &p.query.text).len();
                match k.code {
                    CK::Enter => {
                        let list = overlay::filter(self.sessions.values(), &p.query.text);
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
                        self.submit_composer(&c);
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

    fn submit_composer(&mut self, c: &Composer) {
        let dir = c.dir.text.trim();
        let cwd = if dir.is_empty() { None } else { Some(roboport_core::config::expand_home(dir)) };
        let name = c.name.text.trim();
        self.send(ClientMsg::CreateSession(CreateSession {
            name: (!name.is_empty()).then(|| name.to_owned()),
            cwd,
            command: c.command(),
            isolation: c.isolation,
            size: if self.viewport.cols > 0 { self.viewport } else { Size::new(80, 24) },
        }));
        self.focus = Focus::Panes;
    }

    /// Reads the host clipboard on its own thread: the tools can take seconds, and the IDE must keep
    /// drawing. An empty clipboard sends the key itself
    fn paste_host_clipboard(&mut self, pane: PaneId, key: Option<roboport_proto::KeyEvent>) {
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

    fn link_at(&self, pane: PaneId, col: u16, row: u16) -> Option<String> {
        self.screens.get(&pane)?.lines.get(row as usize)?.get(col as usize)?.link.clone()
    }

    fn open_link(&mut self, url: &str) {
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

    fn on_overlay_mouse(&mut self, m: CME) {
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
            (MouseEventKind::Moved, Some(Hit::PickerRow(i))) => {
                if let Some(Overlay::Picker(p)) = &mut self.overlay {
                    p.selected = i;
                }
            }
            (MouseEventKind::ScrollDown | MouseEventKind::ScrollUp, _) => {
                let down = m.kind == MouseEventKind::ScrollDown;
                match &mut self.overlay {
                    Some(Overlay::Picker(p)) => {
                        let n = overlay::filter(self.sessions.values(), &p.query.text).len();
                        p.selected =
                            if down { (p.selected + 1).min(n.saturating_sub(1)) } else { p.selected.saturating_sub(1) };
                    }
                    Some(Overlay::Menu(_)) => {
                        self.overlay_key(CKE::new(if down { CK::Down } else { CK::Up }, CM::NONE));
                    }
                    Some(Overlay::Review(v)) => v.scroll_by(if down { 3 } else { -3 }),
                    _ => {}
                }
            }
            (MouseEventKind::Down(CMB::Left), Some(Hit::Key(c))) => {
                let effect = self.overlay_key(key(c));
                // Buttons never open the editor, so the effect has no work left
                let _ = effect;
            }
            (MouseEventKind::Down(CMB::Left), Some(Hit::PickerRow(i))) => {
                let Some(Overlay::Picker(p)) = &self.overlay else { return };
                let id = overlay::filter(self.sessions.values(), &p.query.text).get(i).map(|s| s.id);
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
    }

    fn on_mouse(&mut self, m: CME) {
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
                    if let Some(Item::Session(id)) = self.items().get(i) {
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
                MouseEventKind::Down(CMB::Left) => self.select_tab(i),
                MouseEventKind::Down(CMB::Middle) => self.close_tab(i),
                MouseEventKind::ScrollUp => self.step_tab(-1),
                MouseEventKind::ScrollDown => self.step_tab(1),
                _ => {}
            },
            Some(Hit::NewTab) => {
                if let (MouseEventKind::Down(CMB::Left), Some(id)) = (m.kind, self.attached) {
                    self.send(ClientMsg::NewTab { session: id, command: None });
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
        match self.hover {
            Some(Hit::SidebarEdge) => "ew-resize",
            Some(Hit::Split { vertical: true, .. }) => "ew-resize",
            Some(Hit::Split { vertical: false, .. }) => "ns-resize",
            Some(Hit::SidebarHandle | Hit::Tab(_) | Hit::Sidebar(_) | Hit::NewTab | Hit::PaneButton(_)) => "pointer",
            _ => "",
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
        self.persist = true;
    }

    fn open_menu(&mut self, idx: usize, at: (u16, u16)) {
        let Some(Item::Session(id)) = self.items().get(idx).cloned() else { return };
        self.selected = idx;
        let mut items = vec![("open", 'o'), ("rename", 'r'), ("kill", 'x')];
        if self.descendants(id) > 0 {
            items.push((if self.folded.contains(&id) { "unfold helpers" } else { "fold helpers" }, 'f'));
        }
        self.overlay = Some(Overlay::Menu(Menu { id, at, selected: 0, items }));
    }

    /// Close a tab. The last tab ends the session, so that asks first
    fn close_tab(&mut self, index: usize) {
        let Some(s) = self.session() else { return };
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

    fn pane_action(&mut self, action: PaneAction) {
        let Some(pane) = self.active_pane() else { return };
        match action {
            PaneAction::SplitRight => self.send(ClientMsg::Split { pane, dir: SplitDir::Horizontal, command: None }),
            PaneAction::SplitDown => self.send(ClientMsg::Split { pane, dir: SplitDir::Vertical, command: None }),
            PaneAction::Zoom => self.send(ClientMsg::ToggleZoom(pane)),
            PaneAction::Close => {
                let last = self.session().is_some_and(|s| s.tabs.len() == 1 && s.tabs[0].panes.len() <= 1);
                match self.attached {
                    Some(id) if last => self.overlay = Some(Overlay::ConfirmKill(id)),
                    _ => self.send(ClientMsg::ClosePane(pane)),
                }
            }
        }
    }

    /// Move what a drag holds. Returns true when the event is used up
    fn on_drag(&mut self, m: CME) -> bool {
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

    /// Something animates (spinner, start screen drones) or a message must expire
    pub fn needs_tick(&self) -> bool {
        self.session().is_none()
            || self.sessions.values().any(|s| s.status == AgentStatus::Working)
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
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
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
mod tests {
    use super::*;
    use roboport_proto::agent::ApprovalLine;

    fn key(c: CK) -> Event {
        Event::Key(CKE::new(c, CM::NONE))
    }

    fn app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.term_size = Size::new(100, 30);
        let info = ApprovalInfo {
            id: 7,
            session: 1,
            title: "asks".into(),
            lines: vec![ApprovalLine { wider: true, text: "+ domain pypi.org".into() }],
        };
        app.on_server(ServerMsg::Approval(info));
        (app, rx)
    }

    fn sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) -> Vec<ClientMsg> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn notification_click_shows_the_session() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.term_size = Size::new(100, 30);
        app.sessions.insert(2, SessionInfo { id: 2, ..Default::default() });
        app.on_notify_click(9);
        assert_eq!(app.attached, None);
        app.on_notify_click(2);
        assert_eq!(app.attached, Some(2));
        assert!(sent(&mut rx).iter().any(|m| matches!(m, ClientMsg::Attach { session: 2, .. })));
    }

    #[test]
    fn helpers_nest_under_their_parent() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        let mk = |id, parent| SessionInfo {
            id,
            name: format!("s{id}"),
            project: Some("p".into()),
            status: AgentStatus::Working,
            parent,
            last_activity: now(),
            ..Default::default()
        };
        // 1 has helpers 2 and 4, 2 has helper 3, and the parent of 5 is gone
        for s in [mk(1, None), mk(2, Some(1)), mk(3, Some(2)), mk(4, Some(1)), mk(5, Some(9))] {
            app.sessions.insert(s.id, s);
        }
        let rows: Vec<String> = app
            .tree_items()
            .into_iter()
            .filter_map(|(it, lead)| match it {
                Item::Session(id) => Some(format!("{lead}{id}")),
                _ => None,
            })
            .collect();
        assert_eq!(rows, ["├ 1", "│ ├ 2", "│ │ └ 3", "│ └ 4", "└ 5"]);
        assert_eq!(app.ordered_sessions(), [1, 2, 3, 4, 5]);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: Vec<String> =
            (0..10).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect();
        assert!(text.iter().any(|l| l.contains("│ │ └ s3")));
        app.folded.insert(1);
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let row1: String = (0..30).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        assert!(row1.contains("s1 +3"), "{row1}");
        assert_eq!(app.items().len(), 3);
        assert_eq!(app.descendants(1), 3);
    }

    #[test]
    fn band_is_outside_the_panes() {
        let (app, _rx) = app();
        let a = app.areas(Rect::new(0, 0, 100, 30));
        let band = a.approval.unwrap();
        assert_eq!(band.y + band.height, 30);
        assert!(a.panes.y + a.panes.height <= band.y);
        assert!(a.sidebar.is_none_or(|s| s.y + s.height <= band.y));
    }

    #[test]
    fn keys_go_only_to_the_band() {
        let (mut app, mut rx) = app();
        sent(&mut rx);
        // Not armed yet: nothing happens
        app.on_event(key(CK::Char('y')));
        assert_eq!(app.approvals.len(), 1);
        app.approvals[0].1 = Instant::now() - APPROVAL_ARM;
        app.on_event(key(CK::Char('x')));
        app.on_event(key(CK::Enter));
        assert!(sent(&mut rx).iter().all(|m| !matches!(m, ClientMsg::Input { .. } | ClientMsg::Approve { .. })));
        app.on_event(key(CK::Char('y')));
        assert!(app.approvals.is_empty());
        assert!(sent(&mut rx).contains(&ClientMsg::Approve { id: 7, allow: true }));
    }

    #[test]
    fn resize_keys_repeat_while_the_menu_is_open() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        let tab = TabInfo {
            id: 1,
            name: "1".into(),
            layout: Layout::Pane(5),
            active_pane: 5,
            zoomed: None,
            panes: Vec::new(),
        };
        app.sessions.insert(1, SessionInfo { id: 1, tabs: vec![tab], ..Default::default() });
        app.attached = Some(1);
        app.prefix_pending = true;
        let shift = |c| Event::Key(CKE::new(CK::Char(c), CM::SHIFT));
        app.on_event(shift('H'));
        assert!(app.prefix_pending);
        app.on_event(shift('J'));
        assert!(app.prefix_pending);
        let want = |dir, cells| ClientMsg::ResizePane { pane: 5, dir, cells };
        assert_eq!(sent(&mut rx), [want(SplitDir::Horizontal, -1), want(SplitDir::Vertical, 1)]);
        app.on_event(key(CK::Esc));
        assert!(!app.prefix_pending);
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
        Event::Mouse(CME { kind, column, row, modifiers: CM::NONE })
    }

    #[test]
    fn dragging_a_split_line_sends_the_cell_delta() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.hits.push((Rect::new(40, 0, 1, 20), Hit::Split { first: 1, second: 2, vertical: true }));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 40, 5));
        assert!(app.drag.is_some());
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 43, 5));
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 43, 9));
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 41, 9));
        app.on_event(mouse(MouseEventKind::Up(CMB::Left), 41, 9));
        assert!(app.drag.is_none());
        let want = |cells| ClientMsg::ResizeSplit { first: 1, second: 2, cells };
        assert_eq!(sent(&mut rx), [want(3), want(-2)]);
    }

    #[test]
    fn dragging_the_sidebar_edge_changes_the_width() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.term_size = Size::new(100, 30);
        app.sync_viewport();
        sent(&mut rx);
        app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 40, 4));
        assert_eq!(app.sidebar_width, 40);
        assert_eq!(app.viewport.cols, 59);
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 2, 4));
        assert_eq!(app.sidebar_width, MIN_SIDEBAR);
        app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 99, 4));
        assert_eq!(app.sidebar_width, 79);
        app.on_event(mouse(MouseEventKind::Up(CMB::Left), 99, 4));
        assert!(app.drag.is_none());
    }

    fn two_tab_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        let tab = |id: u64, panes: &[u64]| TabInfo {
            id,
            name: id.to_string(),
            layout: Layout::Pane(panes[0]),
            active_pane: panes[0],
            zoomed: None,
            panes: panes
                .iter()
                .map(|&p| PaneInfo { id: p, title: String::new(), status: AgentStatus::Idle, exit_code: None })
                .collect(),
        };
        app.sessions
            .insert(1, SessionInfo { id: 1, tabs: vec![tab(1, &[11, 12]), tab(2, &[21])], ..Default::default() });
        app.attached = Some(1);
        (app, rx)
    }

    fn sample_review() -> Review {
        Review {
            branch: "roboport/x-1-abcd".into(),
            base: "aaaa".into(),
            tip: "bbbb".into(),
            commits: 1,
            unfetched: Some(1),
            stat: " a | 1 +\n".into(),
            diff: (0..40).map(|i| format!("+line {i}\n")).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn review_key_works_on_devvm_sessions_only() {
        let (mut app, mut rx) = two_tab_app();
        app.prefix_pending = true;
        app.on_event(key(CK::Char('G')));
        assert!(sent(&mut rx).is_empty() && app.review_pending.is_none());
        app.sessions.get_mut(&1).unwrap().isolation = Isolation::DevVm;
        app.prefix_pending = true;
        app.on_event(key(CK::Char('G')));
        assert_eq!(sent(&mut rx), [ClientMsg::Review(1)]);
        assert_eq!(app.review_pending, Some(1));
        app.on_server(ServerMsg::Reviewed(sample_review()));
        assert!(matches!(app.overlay, Some(Overlay::Review(_))));
        assert_eq!(app.review_pending, None);
    }

    #[test]
    fn late_review_answer_is_ignored() {
        let (mut app, _rx) = two_tab_app();
        app.on_server(ServerMsg::Reviewed(sample_review()));
        assert!(app.overlay.is_none());
    }

    #[test]
    fn review_popup_keys() {
        let (mut app, mut rx) = two_tab_app();
        app.review_pending = Some(1);
        app.on_server(ServerMsg::Reviewed(sample_review()));
        let scroll = |app: &App| match &app.overlay {
            Some(Overlay::Review(v)) => v.scroll,
            _ => panic!("no popup"),
        };
        app.on_event(key(CK::Char('j')));
        app.on_event(key(CK::Down));
        assert_eq!(scroll(&app), 2);
        app.on_event(key(CK::Char('k')));
        app.on_event(key(CK::Up));
        app.on_event(key(CK::Up));
        assert_eq!(scroll(&app), 0);
        app.on_event(key(CK::End));
        let end = scroll(&app);
        app.on_event(key(CK::PageDown));
        assert_eq!(scroll(&app), end);
        app.on_event(key(CK::Home));
        assert_eq!(scroll(&app), 0);
        assert!(sent(&mut rx).is_empty());
        // esc closes and sends nothing
        app.on_event(key(CK::Esc));
        assert!(app.overlay.is_none() && sent(&mut rx).is_empty());
        // enter fetches and closes
        app.review_pending = Some(1);
        app.on_server(ServerMsg::Reviewed(sample_review()));
        app.on_event(key(CK::Enter));
        assert!(app.overlay.is_none());
        assert_eq!(sent(&mut rx), [ClientMsg::Fetch(1)]);
    }

    #[test]
    fn review_view_cleans_and_expands_text() {
        let mut r = sample_review();
        r.diff = "+a\tb\x1b[2J\n".into();
        r.removed = 4;
        let v = overlay::ReviewView::new(1, r);
        assert!(v.lines.iter().any(|(l, _)| l == "+a    b"));
        assert!(v.lines.iter().all(|(l, _)| !l.contains('\x1b')));
        assert!(v.summary().contains("4 characters removed"));
    }

    #[test]
    fn sidebar_tag_never_shows_unknown_as_zero() {
        use crate::ui::vm_tag;
        let s = |iso, branch: Option<&str>, n| SessionInfo {
            isolation: iso,
            branch: branch.map(Into::into),
            unfetched: n,
            ..Default::default()
        };
        assert_eq!(vm_tag(&s(Isolation::Naked, None, None)), "");
        assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), Some(3))), " vm:3");
        assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), Some(0))), " vm");
        assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), None)), " vm:?");
        assert_eq!(vm_tag(&s(Isolation::DevVm, None, None)), " vm");
    }

    fn start_search(app: &mut App) {
        app.prefix_pending = true;
        app.on_event(key(CK::Char('/')));
    }

    #[test]
    fn search_sends_the_query_and_steps() {
        let (mut app, mut rx) = two_tab_app();
        start_search(&mut app);
        assert!(app.search.as_ref().is_some_and(|s| s.pane == 11 && s.editing));
        app.on_event(key(CK::Char('a')));
        app.on_event(key(CK::Char('b')));
        app.on_event(key(CK::Backspace));
        app.on_event(key(CK::Enter));
        assert!(!app.search.as_ref().unwrap().editing);
        app.on_event(key(CK::Char('n')));
        app.on_event(key(CK::Char('N')));
        assert_eq!(
            sent(&mut rx),
            [
                ClientMsg::Search { pane: 11, query: "a".into() },
                ClientMsg::Search { pane: 11, query: "ab".into() },
                ClientMsg::Search { pane: 11, query: "a".into() },
                ClientMsg::SearchStep { pane: 11, forward: true },
                ClientMsg::SearchStep { pane: 11, forward: false },
            ]
        );
    }

    #[test]
    fn search_esc_goes_back_to_the_live_view() {
        let (mut app, mut rx) = two_tab_app();
        app.screens.insert(11, Default::default());
        start_search(&mut app);
        app.on_event(key(CK::Char('x')));
        app.on_event(key(CK::Esc));
        assert!(app.search.is_none());
        assert_eq!(sent(&mut rx), [ClientMsg::Search { pane: 11, query: "x".into() }, ClientMsg::SearchEnd(11)]);
        // Keys go to the pane again
        app.on_event(key(CK::Char('q')));
        assert!(matches!(sent(&mut rx).as_slice(), [ClientMsg::Input { pane: 11, .. }]));
    }

    #[test]
    fn search_with_an_empty_query_ends_on_enter() {
        let (mut app, mut rx) = two_tab_app();
        start_search(&mut app);
        app.on_event(key(CK::Enter));
        assert!(app.search.is_none());
        assert!(sent(&mut rx).is_empty());
    }

    #[test]
    fn search_ends_when_the_active_pane_changes() {
        let (mut app, mut rx) = two_tab_app();
        app.screens.insert(11, Default::default());
        start_search(&mut app);
        app.sessions.get_mut(&1).unwrap().tabs[0].active_pane = 12;
        app.on_event(key(CK::Char('x')));
        assert!(app.search.is_none());
        let out = sent(&mut rx);
        assert_eq!(out[0], ClientMsg::SearchEnd(11));
        assert!(matches!(out[1], ClientMsg::Input { pane: 12, .. }));
    }

    #[test]
    fn search_field_and_matches_are_drawn() {
        let (mut app, _rx) = two_tab_app();
        app.sidebar_visible = false;
        let mut screen = PaneScreen::default();
        screen.apply(roboport_proto::PaneUpdate {
            pane: 11,
            size: Size::new(20, 3),
            lines: vec![(
                0,
                "ab".chars()
                    .map(|ch| roboport_proto::Cell { ch, flags: roboport_proto::flags::MATCH, ..Default::default() })
                    .collect(),
            )],
            cursor: Default::default(),
            display_offset: 2,
            search: Some(roboport_proto::SearchInfo { current: 2, total: 5 }),
        });
        app.screens.insert(11, screen);
        start_search(&mut app);
        app.on_event(key(CK::Char('a')));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
        t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = t.backend().buffer();
        let rows: Vec<String> =
            (0..10).map(|y| (0..60).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
        let field = rows.iter().find(|r| r.contains("/a")).expect("search field");
        assert!(field.contains("2/5"), "{field}");
        let y = rows.iter().position(|r| r.contains("ab")).unwrap() as u16;
        let row = &rows[y as usize];
        let x = row[..row.find("ab").unwrap()].chars().count() as u16;
        assert_eq!(buf[(x, y)].bg, crate::theme::th().selection_bg);
    }

    #[test]
    fn tab_buttons_close_and_create_tabs() {
        let (mut app, mut rx) = two_tab_app();
        app.hits.push((Rect::new(0, 0, 10, 1), Hit::Tab(0)));
        app.hits.push((Rect::new(30, 0, 3, 1), Hit::NewTab));
        app.hits.push((Rect::new(40, 0, 3, 1), Hit::PaneButton(PaneAction::SplitRight)));
        app.on_event(mouse(MouseEventKind::Down(CMB::Middle), 3, 0));
        assert_eq!(sent(&mut rx), [ClientMsg::ClosePane(11), ClientMsg::ClosePane(12)]);
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 31, 0));
        assert_eq!(sent(&mut rx), [ClientMsg::NewTab { session: 1, command: None }]);
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 41, 0));
        assert_eq!(sent(&mut rx), [ClientMsg::Split { pane: 11, dir: SplitDir::Horizontal, command: None }]);
    }

    #[test]
    fn popup_buttons_act_like_keys_and_outside_clicks_close() {
        let (mut app, mut rx) = two_tab_app();
        app.overlay = Some(Overlay::ConfirmKill(1));
        app.popup = Some(Rect::new(10, 10, 40, 5));
        app.hits.push((Rect::new(11, 13, 8, 1), Hit::Key('y')));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 12, 13));
        assert!(app.overlay.is_none());
        assert_eq!(sent(&mut rx), [ClientMsg::KillSession { id: 1, with_helpers: false }]);
        // Outside click closes; inside click on no button keeps the popup
        app.overlay = Some(Overlay::ConfirmKill(1));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 20, 11));
        assert!(app.overlay.is_some());
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 1, 1));
        assert!(app.overlay.is_none());
        // The composer keeps its text on an outside click
        app.open_composer();
        app.popup = Some(Rect::new(10, 10, 40, 5));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 1, 1));
        assert!(matches!(app.overlay, Some(Overlay::Composer(_))));
    }

    #[test]
    fn right_click_opens_the_session_menu() {
        let (mut app, mut rx) = two_tab_app();
        app.hits.push((Rect::new(0, 2, 20, 1), Hit::Sidebar(1)));
        assert_eq!(app.items(), [Item::Project("~".into()), Item::Session(1)]);
        app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 2));
        let Some(Overlay::Menu(menu)) = &app.overlay else { panic!("no menu") };
        assert_eq!(menu.id, 1);
        app.on_event(key(CK::Char('j')));
        app.on_event(key(CK::Char('j')));
        app.on_event(key(CK::Enter));
        assert!(matches!(app.overlay, Some(Overlay::ConfirmKill(1))));
        assert!(sent(&mut rx).is_empty());
    }

    fn draw_hits(app: &mut App, w: u16) -> Vec<(Rect, Hit)> {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 20)).unwrap();
        app.term_size = Size::new(w, 20);
        app.sidebar_visible = false;
        t.draw(|f| crate::ui::draw(f, app)).unwrap();
        app.hits.clone()
    }

    #[test]
    fn pane_buttons_show_only_on_hover_and_never_overlap() {
        let (mut app, _rx) = two_tab_app();
        let hits = draw_hits(&mut app, 100);
        assert!(!hits.iter().any(|(_, h)| matches!(h, Hit::PaneButton(_))));
        let zone = hits.iter().find(|(_, h)| *h == Hit::ButtonZone).unwrap().0;
        app.hover = Some(Hit::ButtonZone);
        let hits = draw_hits(&mut app, 100);
        let bar: Vec<_> = hits.iter().filter(|(r, _)| r.y == zone.y && r.height == 1).collect();
        let n = bar.iter().filter(|(_, h)| matches!(h, Hit::PaneButton(_))).count();
        assert_eq!(n, 4);
        for (i, (a, ha)) in bar.iter().enumerate() {
            for (b, hb) in &bar[i + 1..] {
                let touch = a.intersects(*b);
                let zone_pair = matches!(ha, Hit::ButtonZone) || matches!(hb, Hit::ButtonZone);
                assert!(!touch || zone_pair, "{ha:?} overlaps {hb:?}");
            }
        }
        // A narrow bar has no room, so no buttons and no zone
        let hits = draw_hits(&mut app, 30);
        assert!(!hits.iter().any(|(_, h)| matches!(h, Hit::PaneButton(_) | Hit::ButtonZone)));
    }

    #[test]
    fn closing_the_last_tab_asks_first() {
        let (mut app, mut rx) = two_tab_app();
        app.sessions.get_mut(&1).unwrap().tabs.truncate(1);
        app.hits.push((Rect::new(0, 0, 10, 1), Hit::Tab(0)));
        app.on_event(mouse(MouseEventKind::Down(CMB::Middle), 3, 0));
        assert!(matches!(app.overlay, Some(Overlay::ConfirmKill(1))));
        assert!(sent(&mut rx).is_empty());
    }

    #[test]
    fn hover_redraws_only_when_the_part_changes() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.hits.push((Rect::new(0, 0, 10, 1), Hit::Sidebar(0)));
        app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
        app.dirty = false;
        app.on_event(mouse(MouseEventKind::Moved, 3, 0));
        assert!(app.dirty);
        app.dirty = false;
        app.on_event(mouse(MouseEventKind::Moved, 4, 0));
        assert!(!app.dirty);
        app.on_event(mouse(MouseEventKind::Moved, 30, 9));
        assert!(app.dirty);
        assert_eq!(app.pointer(), "ew-resize");
        app.on_event(mouse(MouseEventKind::Moved, 50, 9));
        assert_eq!(app.pointer(), "");
    }

    #[test]
    fn the_approval_band_blocks_the_mouse() {
        let (mut app, mut rx) = app();
        sent(&mut rx);
        app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
        assert!(app.drag.is_none());
        assert!(sent(&mut rx).is_empty());
    }

    #[test]
    fn double_click_on_the_edge_hides_and_the_handle_shows() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        app.term_size = Size::new(100, 30);
        app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
        app.on_event(mouse(MouseEventKind::Up(CMB::Left), 30, 4));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
        assert!(!app.sidebar_visible);
        assert!(app.areas(Rect::new(0, 0, 100, 30)).handle.is_some());
        app.hits.clear();
        app.hits.push((Rect::new(0, 0, 1, 30), Hit::SidebarHandle));
        app.on_event(mouse(MouseEventKind::Down(CMB::Left), 0, 3));
        assert!(app.sidebar_visible);
    }

    fn titled(statuses: &[AgentStatus], pane_title: &str) -> App {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        for (i, st) in statuses.iter().enumerate() {
            let id = i as u64 + 1;
            let pane = PaneInfo { id: 10 + id, title: pane_title.into(), status: *st, exit_code: None };
            let tab = TabInfo {
                id,
                name: "1".into(),
                layout: Layout::Pane(10 + id),
                active_pane: 10 + id,
                zoomed: None,
                panes: vec![pane],
            };
            app.sessions.insert(id, SessionInfo { id, status: *st, tabs: vec![tab], ..Default::default() });
        }
        app
    }

    #[test]
    fn title_has_waiting_count_and_pane_title() {
        use AgentStatus::*;
        let mut app = titled(&[], "");
        assert_eq!(app.title(), "roboport");
        let mut app1 = titled(&[Idle], "fix the bug");
        app1.attached = Some(1);
        assert_eq!(app1.title(), "roboport - fix the bug");
        // A busy glyph is not part of the topic
        let mut busy = titled(&[Working], "\u{2810} fix the bug");
        busy.attached = Some(1);
        assert_eq!(busy.title(), "roboport - fix the bug");
        // All 4 waiting statuses count
        app = titled(&[Waiting, Question, Plan, Permission, Idle], "x");
        assert_eq!(app.title(), "roboport (4 waiting)");
        app.attached = Some(2);
        assert_eq!(app.title(), "roboport (4 waiting) - x");
        // No topic
        let mut plain = titled(&[Idle], "Claude Code");
        plain.attached = Some(1);
        assert_eq!(plain.title(), "roboport");
    }

    #[test]
    fn pane_title_cannot_break_the_osc_sequence() {
        assert_eq!(clean_title("a\x1b\\b\x07c\nd"), "a\\bcd");
        assert_eq!(clean_title(&"x".repeat(80)), format!("{}...", "x".repeat(57)));
        assert_eq!(clean_title(&"x".repeat(60)), "x".repeat(60));
    }

    fn app_with_helper() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
        for (id, parent) in [(1, None), (2, Some(1)), (3, None)] {
            app.sessions.insert(id, SessionInfo { id, parent, ..Default::default() });
        }
        (app, rx)
    }

    #[test]
    fn kill_dialog_offers_helpers() {
        let (mut app, mut rx) = app_with_helper();
        app.overlay = Some(Overlay::ConfirmKill(1));
        app.on_event(key(CK::Char('a')));
        assert_eq!(sent(&mut rx), [ClientMsg::KillSession { id: 1, with_helpers: true }]);
        app.overlay = Some(Overlay::ConfirmKill(1));
        app.on_event(key(CK::Char('y')));
        assert_eq!(sent(&mut rx), [ClientMsg::KillSession { id: 1, with_helpers: false }]);
        // Draw the dialog with the helper count
        app.term_size = Size::new(80, 24);
        app.overlay = Some(Overlay::ConfirmKill(1));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: String =
            (0..24).flat_map(|y| (0..80).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
        assert!(text.contains("It has 1 helper session."), "{text}");
    }

    #[test]
    fn review_popup_draws_without_control_characters() {
        let (mut app, _rx) = two_tab_app();
        let mut r = sample_review();
        r.diff = "+ok\n+\x1b]0;x\x07bad\n".into();
        app.term_size = Size::new(100, 30);
        app.overlay = Some(Overlay::Review(Box::new(overlay::ReviewView::new(1, r))));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: String =
            (0..30).flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
        assert!(text.contains("+ok") && text.contains("enter fetch") && text.contains("1 commits"), "{text}");
        assert!(!text.chars().any(|c| c.is_control()));
        // A small terminal must not panic
        let mut small = ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 6)).unwrap();
        app.term_size = Size::new(20, 6);
        small.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }

    fn mk_done(id: u64, parent: Option<u64>, status: AgentStatus, done: Option<DoneBy>) -> SessionInfo {
        SessionInfo {
            id,
            name: format!("s{id}"),
            project: Some("p".into()),
            status,
            parent,
            last_activity: now(),
            done,
            ..Default::default()
        }
    }

    fn done_app(list: Vec<SessionInfo>) -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut cfg = Config::default();
        cfg.ui.notifications = false;
        let mut app = App::new(Mode::Ide, cfg, "/".into(), tx).unwrap();
        app.term_size = Size::new(100, 30);
        for s in list {
            app.sessions.insert(s.id, s);
        }
        (app, rx)
    }

    fn shown(app: &App) -> Vec<String> {
        app.items()
            .into_iter()
            .filter_map(|it| match it {
                Item::Session(id) => Some(format!("s{id}")),
                Item::More { count, .. } => Some(format!("more{count}")),
                Item::Project(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_done_session_collapses_at_once() {
        let (app, _rx) = done_app(vec![
            mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)),
            mk_done(2, None, AgentStatus::Idle, None),
            mk_done(3, None, AgentStatus::Exited, Some(DoneBy::Agent)),
        ]);
        // The idle session that is not done stays: its last activity is new
        assert_eq!(shown(&app), ["s2", "more2"]);
    }

    #[test]
    fn a_done_session_stays_visible_when_it_is_attached_waits_or_has_a_busy_helper() {
        let (mut app, _rx) = done_app(vec![
            mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)),
            mk_done(2, None, AgentStatus::Question, Some(DoneBy::User)),
            mk_done(3, None, AgentStatus::Idle, Some(DoneBy::User)),
            mk_done(4, Some(3), AgentStatus::Working, None),
        ]);
        assert_eq!(shown(&app), ["s2", "s3", "s4", "more1"]);
        app.attached = Some(1);
        assert_eq!(shown(&app), ["s1", "s2", "s3", "s4"]);
    }

    #[test]
    fn the_done_key_marks_confirms_and_removes() {
        let (mut app, mut rx) = done_app(vec![
            mk_done(1, None, AgentStatus::Working, None),
            mk_done(2, None, AgentStatus::Working, Some(DoneBy::Agent)),
            mk_done(3, None, AgentStatus::Working, Some(DoneBy::User)),
            mk_done(4, None, AgentStatus::Working, Some(DoneBy::Fetch)),
        ]);
        app.focus = Focus::Sidebar;
        let expect = |id: u64, done: bool, app: &mut App, rx: &mut _| {
            let idx = app.items().iter().position(|it| *it == Item::Session(id)).unwrap();
            app.selected = idx;
            app.on_event(key(CK::Char('D')));
            let msg = ClientMsg::MarkDone { session: id, done, hint: false, recap: None };
            assert_eq!(sent(rx), [msg], "session {id}");
        };
        expect(1, true, &mut app, &mut rx);
        // The key turns a hint of the agent into a mark of the user
        expect(2, true, &mut app, &mut rx);
        expect(3, false, &mut app, &mut rx);
        expect(4, false, &mut app, &mut rx);
    }

    #[test]
    fn the_prefix_menu_has_the_done_key() {
        let (app, _rx) = done_app(vec![]);
        assert!(app.prefix_menu().iter().any(|(k, _)| *k == "D"));
    }

    #[test]
    fn the_prefix_done_key_acts_on_the_session_on_screen() {
        let (mut app, mut rx) = done_app(vec![mk_done(5, None, AgentStatus::Idle, None)]);
        app.attached = Some(5);
        app.prefix_pending = true;
        app.on_event(key(CK::Char('D')));
        assert_eq!(sent(&mut rx), [ClientMsg::MarkDone { session: 5, done: true, hint: false, recap: None }]);
    }

    #[test]
    fn a_new_recap_of_an_agent_gives_one_notice() {
        let (mut app, _rx) = done_app(vec![]);
        let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::Agent));
        s.done_recap = Some("tests pass".into());
        app.sessions.insert(1, s.clone());
        assert_eq!(app.done_notice(1, None), Some(("roboport: s1".into(), "tests pass".into())));
        // The same text again: no second notice
        assert_eq!(app.done_notice(1, Some(&s)), None);
        // A mark of the user has no notice, and a mark with no recap has none
        s.done = Some(DoneBy::User);
        app.sessions.insert(1, s.clone());
        assert_eq!(app.done_notice(1, None), None);
        s.done = Some(DoneBy::Agent);
        s.done_recap = None;
        app.sessions.insert(1, s);
        assert_eq!(app.done_notice(1, None), None);
    }

    #[test]
    fn the_footer_note_shows_the_recap_of_the_selected_row() {
        let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::Agent));
        s.done_recap = Some("tests pass".into());
        let (mut app, _rx) = done_app(vec![s]);
        app.attached = Some(1);
        app.focus = Focus::Sidebar;
        app.selected = app.items().iter().position(|it| *it == Item::Session(1)).unwrap();
        assert_eq!(app.selected_note().as_deref(), Some("done: tests pass"));
        app.focus = Focus::Panes;
        assert_eq!(app.selected_note(), None);
    }

    #[test]
    fn a_warning_mark_and_note_show_for_a_done_session_that_would_not_be_archived() {
        let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User));
        s.archive_hold = Some("3 commits not fetched".into());
        s.done_recap = Some("tests pass".into());
        let (mut app, _rx) = done_app(vec![s, mk_done(2, None, AgentStatus::Idle, Some(DoneBy::User))]);
        app.expanded.insert("p".into());
        app.focus = Focus::Sidebar;
        app.selected = app.items().iter().position(|it| *it == Item::Session(1)).unwrap();
        // The warning wins over the recap
        assert_eq!(app.selected_note().as_deref(), Some("not archived: 3 commits not fetched"));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> =
            (0..30).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
        let row = |name: &str| rows.iter().find(|r| r.contains(name)).cloned().unwrap_or_default();
        assert!(row("s1").contains("s1 !"), "{rows:?}");
        assert!(!row("s2").contains('!'), "{rows:?}");
    }

    #[test]
    fn the_done_icon_shows_only_for_an_idle_done_session() {
        let mut working = mk_done(2, None, AgentStatus::Working, Some(DoneBy::User));
        working.name = "busy".into();
        let (mut app, _rx) = done_app(vec![mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)), working]);
        // Both stay on screen, so the icons are on screen
        app.attached = Some(1);
        app.expanded.insert("p".into());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> =
            (0..30).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
        let row = |name: &str| rows.iter().find(|r| r.contains(name)).cloned().unwrap_or_default();
        assert!(row("s1").contains('◉'), "{rows:?}");
        assert!(!row("busy").contains('◉'), "{rows:?}");
    }

    fn saved(name: &str, devvm: bool) -> SavedInfo {
        SavedInfo {
            id: 1,
            name: name.into(),
            cwd: "/".into(),
            harness: Some("claude".into()),
            devvm,
            branch: devvm.then(|| "roboport/x".to_string()),
            resumes: !devvm,
        }
    }

    #[test]
    fn saved_popup_keys() {
        let (mut app, mut rx) = app_with_helper();
        app.on_server(ServerMsg::Saved(Vec::new()));
        assert!(app.overlay.is_none());
        app.on_server(ServerMsg::Saved(vec![saved("a", false), saved("b", true)]));
        assert!(matches!(app.overlay, Some(Overlay::Saved(_))));
        // Draw the popup
        app.term_size = Size::new(100, 30);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: String =
            (0..30).flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
        assert!(text.contains("2 sessions from before the runner stopped"), "{text}");
        assert!(text.contains("(resumes)") && text.contains("lost (DevVM), branch roboport/x"), "{text}");
        // Other keys keep the popup
        app.on_event(key(CK::Char('x')));
        assert!(matches!(app.overlay, Some(Overlay::Saved(_))));
        app.on_event(key(CK::Char('r')));
        assert_eq!(sent(&mut rx), [ClientMsg::RestoreSaved { ids: Vec::new() }]);
        app.on_server(ServerMsg::Saved(vec![saved("b", true)]));
        app.on_event(key(CK::Char('d')));
        assert_eq!(sent(&mut rx), [ClientMsg::DismissSaved]);
        // Esc closes it without a message
        app.on_server(ServerMsg::Saved(vec![saved("b", true)]));
        app.on_event(key(CK::Esc));
        assert!(app.overlay.is_none() && sent(&mut rx).is_empty());
    }

    #[test]
    fn kill_dialog_without_helpers_ignores_a() {
        let (mut app, mut rx) = app_with_helper();
        app.overlay = Some(Overlay::ConfirmKill(3));
        app.on_event(key(CK::Char('a')));
        assert!(sent(&mut rx).is_empty());
        assert!(app.overlay.is_none());
    }

    #[test]
    fn escape_denies() {
        let (mut app, mut rx) = app();
        app.approvals[0].1 = Instant::now() - APPROVAL_ARM;
        app.on_event(key(CK::Esc));
        assert!(sent(&mut rx).contains(&ClientMsg::Approve { id: 7, allow: false }));
        app.on_server(ServerMsg::ApprovalDone(7));
        assert!(app.areas(Rect::new(0, 0, 100, 30)).approval.is_none());
    }
}
