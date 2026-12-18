//! Threads, tabs and panes. Lock order: `Runner::state` before `Pane::inner`

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use roboport_core::config::Config;
use roboport_core::layout::{self, Rect};
use roboport_core::policy::Access;
use roboport_core::{policy, project};
use roboport_devvm::repo::{self, RepoSetup};
use roboport_devvm::vm::{self, StartSpec, VmEvent, VmHandle};
use roboport_proto::agent::{AgentOk, AgentReply, AgentRequest, ApprovalInfo, ChildInfo, from_payload, to_payload};
use roboport_proto::*;
use roboport_term::pty::{self, Pty, SpawnSpec};
use roboport_term::vt::VtOptions;
use roboport_term::{PaneTerm, TermEvent};
use tokio::sync::{broadcast, mpsc, watch};

use crate::agent::{self, Bucket, ChildPlan};
use crate::archive::{self, Facts, Step};
use crate::done::{self, DoneMark, Marked};
use crate::review::{self, BranchState, ReviewState};
use crate::saved::{self, Saved, SavedThread};

mod agent_api;
mod archive_ops;
mod panes;
mod render;
mod thread;
mod vms;

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    Thread(ThreadId),
    Removed(ThreadId),
    Notify {
        thread: ThreadId,
        pane: PaneId,
        title: String,
        body: String,
    },
    Clipboard {
        thread: ThreadId,
        text: String,
    },
    /// A DevVM asks for more access
    Approval(ApprovalInfo),
    ApprovalDone(u64),
}

/// Where the program of a pane runs
pub enum Backend {
    Local(Pty),
    /// Program in the thread VM; its proc id is the pane id
    Vm(Arc<VmHandle>),
}

impl Backend {
    fn write(&mut self, id: PaneId, bytes: &[u8]) -> Result<()> {
        match self {
            Backend::Local(pty) => pty.write(bytes)?,
            Backend::Vm(vm) => vm.input(id, bytes.to_vec()),
        }
        Ok(())
    }

    fn resize(&self, id: PaneId, size: Size) {
        match self {
            Backend::Local(pty) => {
                let _ = pty.resize(size);
            }
            Backend::Vm(vm) => vm.resize(id, size),
        }
    }

    fn kill(&mut self, id: PaneId) {
        match self {
            Backend::Local(pty) => {
                let _ = pty.child.kill();
            }
            Backend::Vm(vm) => vm.kill(id),
        }
    }
}

pub struct PaneInner {
    pub term: PaneTerm,
    pub backend: Backend,
    pub generation: u64,
    pub exit_code: Option<i32>,
    pub is_shell: bool,
    pub closed: bool,
    /// Foreground program of a local pane, for panes with no title
    fg: Option<(i32, String)>,
}

impl PaneInner {
    /// The title from the program, or else the name of the foreground program
    pub fn title(&self) -> &str {
        match (self.term.title(), &self.fg) {
            ("", Some((_, name))) => name,
            (t, _) => t,
        }
    }

    fn refresh_fg(&mut self) {
        let Backend::Local(pty) = &self.backend else { return };
        match pty.foreground() {
            Some(pgid) if self.fg.as_ref().is_some_and(|(p, _)| *p == pgid) => {}
            Some(pgid) => self.fg = roboport_term::pty::command_name(pgid).map(|n| (pgid, n)),
            None => self.fg = None,
        }
    }
}

pub struct Pane {
    pub id: PaneId,
    pub thread: ThreadId,
    pub inner: Mutex<PaneInner>,
    pub last_activity: AtomicU64,
}

impl Pane {
    pub fn lock(&self) -> MutexGuard<'_, PaneInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Tab {
    id: TabId,
    name: String,
    layout: Layout,
    active_pane: PaneId,
    zoomed: Option<PaneId>,
}

struct Thread {
    id: ThreadId,
    name: String,
    /// The user gave the name, so the agent title does not replace it
    named: bool,
    project: Option<String>,
    cwd: PathBuf,
    isolation: Isolation,
    harness: Option<String>,
    tabs: Vec<Tab>,
    active_tab: usize,
    created_at: u64,
    /// Connection whose viewport decides pane sizes
    size_owner: Option<u64>,
    /// Pane area of the size owner
    viewport: Size,
    vm: Option<Arc<VmHandle>>,
    /// What the VM can reach and use; DevVM threads only
    access: Option<Access>,
    /// The thread that started this one, with the agent API or with `roboport new` in one of its panes
    parent: Option<ThreadId>,
    /// Started with the agent API: the parent can list and kill it, and it is not saved
    helper: bool,
    /// 0 for top-level threads, parent depth + 1 for the others
    depth: u8,
    /// Rate limit of agent requests
    bucket: Bucket,
    /// A shell or a harness, which a later runner can start again
    restartable: bool,
    /// Branch of a DevVM thread in the host repo
    branch: Option<String>,
    review: ReviewState,
    /// The thread is finished; see `done.rs`
    done: Option<DoneMark>,
    /// An archive job runs for this thread
    archiving: bool,
    /// No new archive job before this time
    archive_next: Option<Instant>,
}

/// A request for more access that waits for the user
struct Approval {
    info: ApprovalInfo,
    /// Id of the request in the guest, for the reply
    guest_id: u64,
    plan: ChildPlan,
    vm: Arc<VmHandle>,
}

/// Where an agent thread comes from
struct ChildCtx {
    access: Access,
    parent: ThreadId,
    depth: u8,
}

#[derive(Default)]
struct State {
    threads: BTreeMap<ThreadId, Thread>,
    panes: HashMap<PaneId, Arc<Pane>>,
    approvals: BTreeMap<u64, Approval>,
    next_id: u64,
}

impl State {
    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn find_pane(&self, pane: PaneId) -> Option<(ThreadId, usize)> {
        self.threads
            .values()
            .find_map(|s| s.tabs.iter().position(|t| layout::panes(&t.layout).contains(&pane)).map(|i| (s.id, i)))
    }
}

/// What a connection has already seen of one pane
#[derive(Default)]
pub struct Seen {
    generation: u64,
    size: Size,
    hashes: Vec<u64>,
    cursor: Cursor,
    offset: u32,
    search: Option<SearchInfo>,
}

/// What a connection has already got of the images of one pane
#[derive(Default)]
pub struct ImagesSeen {
    version: u64,
    /// Image ids that the client has
    sent: HashSet<u32>,
}

pub struct View {
    pub conn: u64,
    pub thread: ThreadId,
    pub viewport: Size,
    pub seen: HashMap<PaneId, Seen>,
    pub images: HashMap<PaneId, ImagesSeen>,
}

pub struct Runner {
    pub config: Config,
    state: Mutex<State>,
    events: broadcast::Sender<RunnerEvent>,
    generation: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    outer: Mutex<OuterColors>,
    next_conn: AtomicU64,
    /// Connections that subscribed to thread updates, which are IDEs that send notifications
    ides: AtomicU64,
    /// Marks the VM containers of this runner
    vm_label: String,
    /// The saved thread list and the offer of the last runner
    saved: Saved,
    /// Which thread each connection shows. Lock order: after `state`
    viewers: Mutex<HashMap<u64, ThreadId>>,
}

/// argv, extra env, is a shell
type Resolved = (Vec<String>, Vec<(String, String)>, bool);

/// How a harness starts again
enum Resume<'a> {
    No,
    /// The last conversation in the folder
    Last,
    Id(&'a str),
}

/// The `resume_args` of a harness with the id in place of `{id}`. The id is checked: it is an argument, never a shell word
fn resume_id_args(template: &[String], id: &str) -> Result<Vec<String>> {
    if template.is_empty() {
        bail!("this harness cannot resume one conversation");
    }
    if !roboport_term::valid_conversation_id(id) {
        bail!("not a conversation id");
    }
    Ok(template.iter().map(|a| a.replace("{id}", id)).collect())
}

/// Same for every start of the runner with the same runtime dir
fn vm_label() -> String {
    let mut h = DefaultHasher::new();
    roboport_core::paths::runtime_dir().hash(&mut h);
    format!("{:016x}", h.finish())
}

fn vms_dir() -> PathBuf {
    roboport_core::paths::state_dir().join("vms")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn short_name(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().take(5).collect();
    let mut name = words.join(" ");
    if name.chars().count() > 32 {
        name = name.chars().take(31).collect::<String>() + "...";
    }
    name
}

impl Runner {
    pub fn new(config: Config) -> Arc<Self> {
        Self::build(config, None)
    }

    /// A runner that saves its thread list in `dir` and offers the list of the last runner
    pub fn with_store(config: Config, dir: PathBuf) -> Arc<Self> {
        Self::build(config, Some(dir))
    }

    fn build(config: Config, dir: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            config,
            state: Mutex::new(State::default()),
            events: broadcast::channel(1024).0,
            generation: watch::channel(0).0,
            shutdown: watch::channel(false).0,
            outer: Mutex::new(OuterColors::default()),
            next_conn: AtomicU64::new(1),
            ides: AtomicU64::new(0),
            vm_label: vm_label(),
            saved: Saved::open(dir),
            viewers: Mutex::new(HashMap::new()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn next_conn(&self) -> u64 {
        self.next_conn.fetch_add(1, Ordering::Relaxed)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }

    pub fn generation(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    pub fn ide_connected(&self, connected: bool) {
        if connected {
            self.ides.fetch_add(1, Ordering::Relaxed);
        } else {
            self.ides.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// With no IDE open, the runner tells the user that a thread waits
    fn notify_waiting(&self, thread: ThreadId, status: AgentStatus, text: Option<String>) {
        if !self.config.ui.notifications || self.ides.load(Ordering::Relaxed) > 0 {
            return;
        }
        let name = {
            let st = self.state();
            match st.threads.get(&thread) {
                Some(s) => self.info(&st, s).name,
                None => return,
            }
        };
        let reason = match status {
            AgentStatus::Question => "asks a question",
            AgentStatus::Plan => "wants you to approve a plan",
            AgentStatus::Permission => "needs a permission decision",
            _ => "needs your input",
        };
        // The program text is only useful when no hook gave the reason
        let body = match text.filter(|t| status == AgentStatus::Waiting && !t.trim().is_empty()) {
            Some(t) => t,
            None => reason.to_owned(),
        };
        desktop_notify(&format!("roboport: {name}"), &body);
    }

    fn emit(&self, ev: RunnerEvent) {
        let _ = self.events.send(ev);
    }

    fn bump(&self) {
        self.generation.send_modify(|g| *g += 1);
    }

    fn thread_panes(&self, sid: ThreadId) -> Vec<Arc<Pane>> {
        let st = self.state();
        let Some(s) = st.threads.get(&sid) else { return Vec::new() };
        s.tabs.iter().flat_map(|t| layout::panes(&t.layout)).filter_map(|id| st.panes.get(&id).cloned()).collect()
    }

    fn pane(&self, id: PaneId) -> Option<Arc<Pane>> {
        self.state().panes.get(&id).cloned()
    }

    /// A pane of this thread only: a VM must not name the pane of another thread
    fn thread_pane(&self, sid: ThreadId, id: PaneId) -> Option<Arc<Pane>> {
        self.pane(id).filter(|p| p.thread == sid)
    }

    // ---- queries ----

    fn info(&self, st: &State, s: &Thread) -> ThreadInfo {
        let mut status = AgentStatus::Idle;
        let mut any = false;
        let mut last_activity = s.created_at;
        let mut tabs = Vec::new();
        for t in &s.tabs {
            let mut panes = Vec::new();
            for id in layout::panes(&t.layout) {
                let Some(pane) = st.panes.get(&id) else {
                    continue;
                };
                last_activity = last_activity.max(pane.last_activity.load(Ordering::Relaxed));
                let p = pane.lock();
                let ps = p.term.status();
                status = if any { status.max(ps) } else { ps };
                any = true;
                panes.push(PaneInfo { id, title: p.title().to_owned(), status: ps, exit_code: p.exit_code });
            }
            tabs.push(TabInfo {
                id: t.id,
                name: t.name.clone(),
                layout: t.layout.clone(),
                active_pane: t.active_pane,
                zoomed: t.zoomed,
                panes,
            });
        }
        let title = tabs
            .get(s.active_tab)
            .and_then(|t| t.panes.iter().find(|p| p.id == t.active_pane))
            .map(|p| p.title.clone())
            .unwrap_or_default();
        // A thread without a user name takes the title of the first tab
        let first = tabs.first().and_then(|t| t.panes.iter().find(|p| p.id == t.active_pane));
        let name = match first.and_then(|p| roboport_proto::title_topic(&p.title)) {
            Some(topic) if !s.named => topic.to_owned(),
            _ => s.name.clone(),
        };
        ThreadInfo {
            id: s.id,
            name,
            project: s.project.clone(),
            cwd: s.cwd.clone(),
            isolation: s.isolation,
            harness: s.harness.clone(),
            status,
            title,
            created_at: s.created_at,
            last_activity,
            tabs,
            active_tab: s.active_tab,
            parent: s.parent,
            unfetched: s.review.unfetched,
            branch: s.branch.clone(),
            dirty: s.review.dirty,
            archive_hold: archive::cached_hold(
                &self.facts(st, s, false),
                s.review.unfetched,
                s.review.dirty,
                s.review.vm_stopped,
            ),
            done: s.done.as_ref().map(|d| d.by),
            done_recap: s.done.as_ref().and_then(|d| d.recap.clone()),
        }
    }

    pub fn thread_info(&self, profile: Profile, id: ThreadId) -> Option<ThreadInfo> {
        let st = self.state();
        let s = st.threads.get(&id)?;
        policy::may_access(profile, s.isolation).then(|| self.info(&st, s))
    }

    pub fn list(&self, profile: Profile) -> Vec<ThreadInfo> {
        let st = self.state();
        st.threads.values().filter(|s| policy::may_access(profile, s.isolation)).map(|s| self.info(&st, s)).collect()
    }

    fn check_thread(&self, st: &State, profile: Profile, id: ThreadId) -> Result<()> {
        match st.threads.get(&id) {
            Some(s) if policy::may_access(profile, s.isolation) => Ok(()),
            _ => bail!("no such thread"),
        }
    }

    fn pane_checked(&self, profile: Profile, pane: PaneId) -> Result<Arc<Pane>> {
        let st = self.state();
        let p = st.panes.get(&pane).context("no such pane")?.clone();
        self.check_thread(&st, profile, p.thread)?;
        Ok(p)
    }

    pub fn set_outer_colors(&self, colors: OuterColors) {
        *self.outer.lock().unwrap() = colors;
        let st = self.state();
        for pane in st.panes.values() {
            pane.lock().term.set_outer_colors(colors);
        }
    }

    pub fn shutdown(&self) {
        self.saved.freeze(|| self.snapshot());
        let vms: Vec<Arc<VmHandle>> = self.state().threads.values_mut().filter_map(|s| s.vm.take()).collect();
        let ids: Vec<PaneId> = self.state().panes.keys().copied().collect();
        for id in ids {
            self.remove_pane(id);
        }
        let stops: Vec<_> = vms.into_iter().map(|vm| std::thread::spawn(move || vm.stop())).collect();
        for t in stops {
            let _ = t.join();
        }
        let _ = self.shutdown.send(true);
    }
}

fn desktop_notify(title: &str, body: &str) {
    // A test must never show a notification on the desktop of the developer
    if cfg!(test) {
        return;
    }
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "roboport", "--", title, body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

fn rand_u32() -> u32 {
    let mut b = [0u8; 4];
    // SAFETY: valid buffer and length
    unsafe { libc::getrandom(b.as_mut_ptr().cast(), b.len(), 0) };
    u32::from_ne_bytes(b)
}
