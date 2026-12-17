//! Sessions, tabs and panes. Lock order: `Runner::state` before `Pane::inner`

use std::collections::{BTreeMap, HashMap};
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
use crate::saved::{self, Saved, SavedSession};

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    Session(SessionId),
    Removed(SessionId),
    Notify {
        session: SessionId,
        pane: PaneId,
        title: String,
        body: String,
    },
    Clipboard {
        session: SessionId,
        text: String,
    },
    /// A DevVM asks for more access
    Approval(ApprovalInfo),
    ApprovalDone(u64),
}

/// Where the program of a pane runs
pub enum Backend {
    Local(Pty),
    /// Program in the session VM; its proc id is the pane id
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
    pub session: SessionId,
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

struct Session {
    id: SessionId,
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
    /// What the VM can reach and use; DevVM sessions only
    access: Option<Access>,
    /// The session that started this one with the agent API
    parent: Option<SessionId>,
    /// 0 for sessions of the user, parent depth + 1 for agent sessions
    depth: u8,
    /// Rate limit of agent requests
    bucket: Bucket,
    /// A shell or a harness, which a later runner can start again
    restartable: bool,
    /// Branch of a DevVM session in the host repo
    branch: Option<String>,
    review: ReviewState,
    /// The session is finished; see `done.rs`
    done: Option<DoneMark>,
    /// An archive job runs for this session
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

/// Where an agent session comes from
struct ChildCtx {
    access: Access,
    parent: SessionId,
    depth: u8,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<SessionId, Session>,
    panes: HashMap<PaneId, Arc<Pane>>,
    approvals: BTreeMap<u64, Approval>,
    next_id: u64,
}

impl State {
    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn find_pane(&self, pane: PaneId) -> Option<(SessionId, usize)> {
        self.sessions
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

pub struct View {
    pub conn: u64,
    pub session: SessionId,
    pub viewport: Size,
    pub seen: HashMap<PaneId, Seen>,
}

pub struct Runner {
    pub config: Config,
    state: Mutex<State>,
    events: broadcast::Sender<RunnerEvent>,
    generation: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    outer: Mutex<OuterColors>,
    next_conn: AtomicU64,
    /// Connections that subscribed to session updates, which are IDEs that send notifications
    ides: AtomicU64,
    /// Marks the VM containers of this runner
    vm_label: String,
    /// The saved session list and the offer of the last runner
    saved: Saved,
    /// Which session each connection shows. Lock order: after `state`
    viewers: Mutex<HashMap<u64, SessionId>>,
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
    if !roboport_term::valid_session_id(id) {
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

    /// A runner that saves its session list in `dir` and offers the list of the last runner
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

    /// With no IDE open, the runner tells the user that a session waits
    fn notify_waiting(&self, session: SessionId, status: AgentStatus, text: Option<String>) {
        if !self.config.ui.notifications || self.ides.load(Ordering::Relaxed) > 0 {
            return;
        }
        let name = {
            let st = self.state();
            match st.sessions.get(&session) {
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

    // ---- spawning ----

    fn resolve(&self, cmd: &CommandSpec, in_vm: bool) -> Result<Resolved> {
        Ok(match cmd {
            CommandSpec::Shell if in_vm => (
                ["/bin/sh", "-c", "command -v bash >/dev/null && exec bash -l; exec sh -l"].map(String::from).to_vec(),
                Vec::new(),
                true,
            ),
            CommandSpec::Shell => (vec![self.config.shell()], Vec::new(), true),
            CommandSpec::Argv(argv) if !argv.is_empty() => (argv.clone(), Vec::new(), false),
            CommandSpec::Argv(_) => bail!("empty command"),
            CommandSpec::Harness { name, prompt } => self.resolve_harness(name, prompt.as_deref(), Resume::No)?,
            CommandSpec::Resume { name } => self.resolve_harness(name, None, Resume::Last)?,
            CommandSpec::ResumeId { name, id } => self.resolve_harness(name, None, Resume::Id(id))?,
        })
    }

    fn resolve_harness(&self, name: &str, prompt: Option<&str>, resume: Resume) -> Result<Resolved> {
        let h = self.config.harness.get(name).with_context(|| format!("unknown harness '{name}'"))?;
        let mut argv = h.command.clone();
        if h.claude_hooks {
            argv = crate::claude_hooks::wrap(argv);
        }
        match resume {
            Resume::No => {}
            Resume::Last => argv.extend(h.continue_args.iter().cloned()),
            Resume::Id(id) => argv.extend(resume_id_args(&h.resume_args, id)?),
        }
        if h.prompt_arg
            && let Some(p) = prompt.filter(|p| !p.trim().is_empty())
        {
            argv.push(p.to_string());
        }
        let env = h.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Ok((argv, env, false))
    }

    fn spawn_pane(
        self: &Arc<Self>,
        session: SessionId,
        id: PaneId,
        cmd: &CommandSpec,
        cwd: &Path,
        size: Size,
        vm: Option<&Arc<VmHandle>>,
    ) -> Result<Arc<Pane>> {
        let (argv, extra, is_shell) = self.resolve(cmd, vm.is_some())?;
        let mut env = if vm.is_some() { vm::guest_env() } else { Vec::new() };
        env.extend(extra);
        env.push(("ROBOPORT".into(), "1".into()));
        env.push(("ROBOPORT_SESSION".into(), session.to_string()));
        env.push(("ROBOPORT_PANE".into(), id.to_string()));
        let size = Size::new(size.cols.max(2), size.rows.max(1)).clamped();
        let (backend, reader) = match vm {
            Some(vm) => {
                vm.exec(id, argv, env, vm.workdir.clone(), size);
                (Backend::Vm(Arc::clone(vm)), None)
            }
            None => {
                let (pty, reader) = pty::spawn(SpawnSpec { argv: &argv, cwd, env: &env, size })?;
                (Backend::Local(pty), Some(reader))
            }
        };
        let mut term = PaneTerm::new(
            size,
            VtOptions {
                scrollback: self.config.runner.scrollback,
                // DevVMs have their own option, because a VM agent can put a command into the clipboard
                clipboard_write: if vm.is_some() {
                    self.config.devvm.clipboard_write
                } else {
                    self.config.runner.clipboard_write
                },
            },
        );
        term.set_outer_colors(*self.outer.lock().unwrap());
        let pane = Arc::new(Pane {
            id,
            session,
            inner: Mutex::new(PaneInner {
                term,
                backend,
                generation: 1,
                exit_code: None,
                is_shell,
                closed: false,
                fg: None,
            }),
            last_activity: AtomicU64::new(now()),
        });
        let Some(reader) = reader else { return Ok(pane) };
        let runner = Arc::clone(self);
        let p = Arc::clone(&pane);
        std::thread::Builder::new()
            .name(format!("pane-{id}"))
            .spawn(move || runner.read_loop(p, reader))
            .context("spawn reader thread")?;
        Ok(pane)
    }

    fn read_loop(self: Arc<Self>, pane: Arc<Pane>, mut reader: Box<dyn Read + Send>) {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            self.feed(&pane, &buf[..n]);
        }
        self.pane_exited(&pane);
    }

    /// Update the foreground program names, for panes without a title
    pub fn poll_foreground(&self) {
        let panes: Vec<Arc<Pane>> = self.state().panes.values().cloned().collect();
        let mut changed = Vec::new();
        for pane in panes {
            let mut p = pane.lock();
            let before = p.title().to_owned();
            p.refresh_fg();
            if p.title() != before {
                changed.push(pane.session);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        for sid in changed {
            self.emit(RunnerEvent::Session(sid));
        }
    }

    /// Program output into the pane emulator
    fn feed(&self, pane: &Arc<Pane>, bytes: &[u8]) {
        let (events, changed, waiting, turn_ended, new_work) = {
            let mut p = pane.lock();
            let before = (p.term.status(), p.title().to_owned());
            let events = p.term.feed(bytes);
            for ev in &events {
                if let TermEvent::PtyWrite(reply) = ev {
                    let _ = p.backend.write(pane.id, reply);
                }
            }
            p.generation += 1;
            p.refresh_fg();
            let after = (p.term.status(), p.title().to_owned());
            let became_waiting = after.0.is_waiting() && !before.0.is_waiting();
            let turn_ended = before.0 == AgentStatus::Working && after.0 != AgentStatus::Working;
            // Only a change of the status counts: a program that redraws its screen changes nothing here
            let new_work = (after.0 == AgentStatus::Working && before.0 != AgentStatus::Working) || became_waiting;
            (events, before != after, became_waiting.then_some(after.0), turn_ended, new_work)
        };
        if turn_ended && let Some(s) = self.state().sessions.get_mut(&pane.session) {
            s.review.stale = true;
        }
        if new_work {
            self.clear_done(pane.session);
        }
        pane.last_activity.store(now(), Ordering::Relaxed);
        if let Some(status) = waiting {
            let text = events.iter().find_map(|e| match e {
                TermEvent::Notify { title, body } => {
                    Some(if body.trim().is_empty() { title.clone() } else { body.clone() })
                }
                _ => None,
            });
            self.notify_waiting(pane.session, status, text);
        }
        for ev in events {
            match ev {
                TermEvent::Notify { title, body } => {
                    self.emit(RunnerEvent::Notify { session: pane.session, pane: pane.id, title, body })
                }
                // Only the focused pane may copy: a pane in the background or in another tab cannot change the clipboard
                TermEvent::ClipboardStore(text) if self.is_active_pane(&pane) => {
                    self.emit(RunnerEvent::Clipboard { session: pane.session, text })
                }
                TermEvent::ClipboardStore(_) => {}
                TermEvent::Done => self.set_done(pane.session, DoneBy::Agent, None),
                TermEvent::PtyWrite(_) => {}
            }
        }
        if changed {
            self.emit(RunnerEvent::Session(pane.session));
        }
        self.bump();
    }

    /// The focused pane of the shown tab of its session
    fn is_active_pane(&self, pane: &Pane) -> bool {
        let st = self.state();
        st.sessions.get(&pane.session).and_then(|s| s.tabs.get(s.active_tab)).is_some_and(|t| t.active_pane == pane.id)
    }

    fn pane_exited(&self, pane: &Arc<Pane>) {
        let mut code = None;
        // The child can still be alive for a moment after the PTY closes
        for _ in 0..40 {
            let mut p = pane.lock();
            if p.closed {
                return;
            }
            if let Backend::Local(pty) = &mut p.backend
                && let Ok(Some(status)) = pty.child.try_wait()
            {
                code = Some(status.exit_code() as i32);
                break;
            }
            drop(p);
            std::thread::sleep(Duration::from_millis(50));
        }
        self.finish_pane(pane, code.unwrap_or(-1));
    }

    fn finish_pane(&self, pane: &Arc<Pane>, code: i32) {
        let is_shell = {
            let mut p = pane.lock();
            if p.closed || p.exit_code.is_some() {
                return;
            }
            p.exit_code = Some(code);
            p.term.on_exit();
            p.generation += 1;
            p.is_shell
        };
        if is_shell || !self.config.runner.keep_exited {
            self.remove_pane(pane.id);
        } else {
            self.emit(RunnerEvent::Session(pane.session));
            self.bump();
        }
    }

    /// Remove a pane from its tab; drops empty tabs and sessions
    fn remove_pane(&self, pane_id: PaneId) {
        let mut st = self.state();
        let Some(pane) = st.panes.remove(&pane_id) else {
            return;
        };
        {
            let mut p = pane.lock();
            p.closed = true;
            p.backend.kill(pane_id);
        }
        let Some((sid, tab_idx)) = st.find_pane(pane_id) else {
            return;
        };
        let session = st.sessions.get_mut(&sid).unwrap();
        let tab = session.tabs.remove(tab_idx);
        let zoomed = tab.zoomed.filter(|z| *z != pane_id);
        match layout::remove(tab.layout, pane_id) {
            Some(new_layout) => {
                let active = if tab.active_pane == pane_id { layout::panes(&new_layout)[0] } else { tab.active_pane };
                session.tabs.insert(
                    tab_idx,
                    Tab { id: tab.id, name: tab.name, layout: new_layout, active_pane: active, zoomed },
                );
            }
            None => {
                // Tabs after the removed one move one place to the left
                if tab_idx < session.active_tab {
                    session.active_tab -= 1;
                }
                if session.active_tab >= session.tabs.len() {
                    session.active_tab = session.tabs.len().saturating_sub(1);
                }
            }
        }
        if session.tabs.is_empty() {
            let removed = st.sessions.remove(&sid);
            let stale: Vec<u64> =
                st.approvals.iter().filter(|(_, a)| a.info.session == sid).map(|(id, _)| *id).collect();
            for id in stale {
                st.approvals.remove(&id);
                self.emit(RunnerEvent::ApprovalDone(id));
            }
            if let Some(vm) = removed.and_then(|s| s.vm) {
                std::thread::spawn(move || vm.stop());
            }
            self.emit(RunnerEvent::Removed(sid));
        } else {
            self.emit(RunnerEvent::Session(sid));
        }
        drop(st);
        self.bump();
    }

    // ---- DevVMs ----

    /// Removes VMs of an earlier runner that crashed. Blocks
    pub fn cleanup_stale_vms(&self) {
        vm::cleanup_stale(&self.vm_label, &vms_dir());
    }

    fn start_vm(
        self: &Arc<Self>,
        sid: SessionId,
        repo: Option<RepoSetup>,
        mut config: roboport_core::config::DevVm,
        access: &Access,
    ) -> Result<Arc<VmHandle>> {
        config.network = access.network.clone();
        config.secret_env = access.secret_env.clone();
        if !access.github {
            config.github_secret.clear();
        }
        let nonce: u32 = rand_u32();
        let name = format!("roboport-vm-{sid}-{nonce:08x}");
        let (tx, rx) = mpsc::unbounded_channel();
        let _guard = tokio::runtime::Handle::try_current().context("DevVMs need the async runtime")?.enter();
        let handle = vm::start(
            StartSpec {
                config,
                dir: vms_dir().join(&name),
                name,
                runner_label: self.vm_label.clone(),
                repo,
                files: Vec::new(),
            },
            tx,
        );
        let runner = Arc::downgrade(self);
        tokio::spawn(async move { route_vm_events(runner, sid, rx).await });
        Ok(handle)
    }

    /// Copies the session branch from its VM into the host repo
    pub async fn fetch(&self, profile: Profile, sid: SessionId) -> Result<String> {
        let vm = {
            let st = self.state();
            self.check_session(&st, profile, sid)?;
            st.sessions[&sid].vm.clone().context("not a DevVM session")?
        };
        let r = vm.repo.as_ref().context("this session has no repo")?;
        let tip = repo::fetch_back(&vm, r).await?;
        // The VM branch can have a new commit since the bundle; ask the VM what is left
        self.set_stale(sid);
        let left = self.refresh_one(sid).await.ok().flatten();
        let status = self.session_info(Profile::Owner, sid).map(|i| i.status);
        let done = status.is_some_and(|s| review::fetch_marks_done(left, s));
        if done {
            self.set_done(sid, DoneBy::Fetch, None);
        }
        let note = if done { " (marked done)" } else { "" };
        Ok(format!("{} in {}: {tip}{note}", r.branch, r.host_root.display()))
    }

    /// The VM is gone: the count is unknown from now on
    fn vm_stopped(&self, sid: SessionId) {
        if let Some(s) = self.state().sessions.get_mut(&sid) {
            s.review.vm_stopped = true;
            s.review.unfetched = None;
            s.review.dirty = None;
        }
        self.emit(RunnerEvent::Session(sid));
    }

    fn set_stale(&self, sid: SessionId) {
        if let Some(s) = self.state().sessions.get_mut(&sid) {
            s.review.stale = true;
            s.review.checked = None;
        }
    }

    /// The VM of a session with a repo
    fn repo_vm(&self, profile: Profile, sid: SessionId) -> Result<Arc<VmHandle>> {
        let st = self.state();
        self.check_session(&st, profile, sid)?;
        let vm = st.sessions[&sid].vm.clone().context("not a DevVM session")?;
        if vm.repo.is_none() {
            bail!("this session has no repo");
        }
        Ok(vm)
    }

    /// Stores the result of a query. The count is unknown after an error
    fn store_unfetched(&self, sid: SessionId, count: Option<u32>, dirty: Option<u32>) {
        let changed = {
            let mut st = self.state();
            let Some(s) = st.sessions.get_mut(&sid) else { return };
            let changed = s.review.unfetched != count || s.review.dirty != dirty;
            s.review.unfetched = count;
            s.review.dirty = dirty;
            s.review.checked = Some(Instant::now());
            s.review.stale = false;
            s.review.in_flight = false;
            changed
        };
        if changed {
            self.emit(RunnerEvent::Session(sid));
        }
    }

    /// Takes the slot for one query of a session. False when one runs already
    fn claim_review(&self, sid: SessionId) -> bool {
        match self.state().sessions.get_mut(&sid) {
            Some(s) if !s.review.in_flight => {
                s.review.in_flight = true;
                true
            }
            _ => false,
        }
    }

    /// Reads the diff of the session branch from the VM. All text is clean
    pub async fn review(&self, profile: Profile, sid: SessionId) -> Result<Review> {
        let vm = self.repo_vm(profile, sid)?;
        if !self.claim_review(sid) {
            bail!("a review is running for this session");
        }
        let r = vm.repo.as_ref().context("this session has no repo")?;
        let res = async {
            let host_tip = repo::host_tip(r).await;
            let raw = tokio::time::timeout(review::REVIEW_TIMEOUT, repo::review(&vm, r, host_tip.as_deref(), true))
                .await
                .context("the VM took too long")??;
            let base = r.base.get().cloned().unwrap_or_default();
            Ok::<_, anyhow::Error>(review::build_review(&r.branch, &base, host_tip.as_deref(), &raw))
        }
        .await;
        self.store_unfetched(sid, res.as_ref().ok().and_then(|r| r.unfetched), res.as_ref().ok().map(|r| r.dirty));
        res
    }

    /// Fresh count of commits that are not in the host repo yet. Never the cached value.
    /// Only `Ok(0)` means that no commit is lost; an error means unknown.
    /// Files that are not committed are not in the count: use `check_branch` for them
    pub async fn check_unfetched(&self, profile: Profile, sid: SessionId) -> Result<u32> {
        Ok(self.check_branch(profile, sid).await?.unfetched)
    }

    /// Fresh state of the session branch in the VM: commits not fetched, and files not committed
    pub async fn check_branch(&self, profile: Profile, sid: SessionId) -> Result<BranchState> {
        let vm = self.repo_vm(profile, sid)?;
        let r = vm.repo.as_ref().context("this session has no repo")?;
        let host_tip = repo::host_tip(r).await;
        let raw = tokio::time::timeout(review::QUERY_TIMEOUT, repo::review(&vm, r, host_tip.as_deref(), false))
            .await
            .context("the VM took too long")??;
        Ok(BranchState {
            unfetched: roboport_devvm::repo::unfetched(&raw.meta, host_tip.as_deref()),
            dirty: raw.meta.dirty,
        })
    }

    /// Updates the cached count of one session. None when another query runs for it
    async fn refresh_one(&self, sid: SessionId) -> Result<Option<BranchState>> {
        if !self.claim_review(sid) {
            return Ok(None);
        }
        let res = self.check_branch(Profile::Owner, sid).await;
        self.store_unfetched(sid, res.as_ref().ok().map(|b| b.unfetched), res.as_ref().ok().map(|b| b.dirty));
        res.map(Some)
    }

    /// The daemon calls this every second. It starts at most one query, and only for a session that
    /// is due (see `review::needs_refresh`): no fast poll
    pub fn refresh_reviews(self: &Arc<Self>) {
        let due = {
            let st = self.state();
            let ide = self.ides.load(Ordering::Relaxed) > 0;
            st.sessions
                .values()
                .find(|s| s.vm.as_ref().is_some_and(|v| v.repo.is_some()) && s.review.due(true, ide))
                .map(|s| s.id)
        };
        if let Some(sid) = due {
            let r = Arc::clone(self);
            tokio::spawn(async move {
                let _ = r.refresh_one(sid).await;
            });
        }
    }

    fn session_panes(&self, sid: SessionId) -> Vec<Arc<Pane>> {
        let st = self.state();
        let Some(s) = st.sessions.get(&sid) else { return Vec::new() };
        s.tabs.iter().flat_map(|t| layout::panes(&t.layout)).filter_map(|id| st.panes.get(&id).cloned()).collect()
    }

    fn pane(&self, id: PaneId) -> Option<Arc<Pane>> {
        self.state().panes.get(&id).cloned()
    }

    /// A pane of this session only: a VM must not name the pane of another session
    fn session_pane(&self, sid: SessionId, id: PaneId) -> Option<Arc<Pane>> {
        self.pane(id).filter(|p| p.session == sid)
    }

    // ---- queries ----

    fn info(&self, st: &State, s: &Session) -> SessionInfo {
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
        // A session without a user name takes the title of the first tab
        let first = tabs.first().and_then(|t| t.panes.iter().find(|p| p.id == t.active_pane));
        let name = match first.and_then(|p| roboport_proto::title_topic(&p.title)) {
            Some(topic) if !s.named => topic.to_owned(),
            _ => s.name.clone(),
        };
        SessionInfo {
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

    pub fn session_info(&self, profile: Profile, id: SessionId) -> Option<SessionInfo> {
        let st = self.state();
        let s = st.sessions.get(&id)?;
        policy::may_access(profile, s.isolation).then(|| self.info(&st, s))
    }

    pub fn list(&self, profile: Profile) -> Vec<SessionInfo> {
        let st = self.state();
        st.sessions.values().filter(|s| policy::may_access(profile, s.isolation)).map(|s| self.info(&st, s)).collect()
    }

    fn check_session(&self, st: &State, profile: Profile, id: SessionId) -> Result<()> {
        match st.sessions.get(&id) {
            Some(s) if policy::may_access(profile, s.isolation) => Ok(()),
            _ => bail!("no such session"),
        }
    }

    fn pane_checked(&self, profile: Profile, pane: PaneId) -> Result<Arc<Pane>> {
        let st = self.state();
        let p = st.panes.get(&pane).context("no such pane")?.clone();
        self.check_session(&st, profile, p.session)?;
        Ok(p)
    }

    // ---- commands ----

    pub fn create_session(self: &Arc<Self>, profile: Profile, req: CreateSession) -> Result<SessionId> {
        policy::may_create(profile, req.isolation).map_err(anyhow::Error::msg)?;
        self.create_inner(req, profile, None)
    }

    fn create_inner(
        self: &Arc<Self>,
        req: CreateSession,
        profile: Profile,
        child: Option<ChildCtx>,
    ) -> Result<SessionId> {
        let cwd = req
            .cwd
            .filter(|d| d.is_dir())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"));
        let project = project::project_name(&cwd);
        let (harness, default_name) = match &req.command {
            CommandSpec::Harness { name, prompt: Some(p) } if !p.trim().is_empty() => {
                (Some(name.clone()), short_name(p))
            }
            CommandSpec::Harness { name, .. } | CommandSpec::Resume { name } | CommandSpec::ResumeId { name, .. } => {
                (Some(name.clone()), name.clone())
            }
            CommandSpec::Shell => (None, "shell".into()),
            CommandSpec::Argv(argv) => (
                None,
                argv.first()
                    .and_then(|a| Path::new(a).file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "command".into()),
            ),
        };
        let (sid, tid, pid) = {
            let mut st = self.state();
            (st.next(), st.next(), st.next())
        };
        let named = req.name.as_ref().is_some_and(|n| !n.trim().is_empty());
        let name = req.name.filter(|n| !n.trim().is_empty()).unwrap_or(default_name);
        // Settings come from the user config by folder name, never from files in the folder
        let settings_name = project::settings_name(&cwd);
        let devvm = self.config.devvm_for(settings_name.as_deref());
        let (access, parent, depth) = match child {
            Some(c) => (Some(c.access), Some(c.parent), c.depth),
            None if req.isolation == Isolation::DevVm => {
                let base = Access::from_config(&self.config.devvm);
                let access =
                    policy::project_access(profile, &base, Access::from_config(&devvm), settings_name.as_deref())
                        .map_err(anyhow::Error::msg)?;
                (Some(access), None, 0)
            }
            None => (None, None, 0),
        };
        let restartable = matches!(
            req.command,
            CommandSpec::Harness { .. }
                | CommandSpec::Resume { .. }
                | CommandSpec::ResumeId { .. }
                | CommandSpec::Shell
        );
        let mut branch = None;
        let vm = if let Some(access) = access.as_ref().filter(|_| req.isolation == Isolation::DevVm) {
            let repo = project::git_root(&cwd).map(|root| RepoSetup {
                dir_name: root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into()),
                origin: repo::origin_url(&root),
                base: Default::default(),
                host_root: root,
                // Session ids start again at 1 with each runner, and a fetch replaces the host branch
                branch: format!("roboport/{}-{sid}-{:04x}", repo::branch_slug(&name), rand_u32() & 0xffff),
            });
            branch = repo.as_ref().map(|r| r.branch.clone());
            Some(self.start_vm(sid, repo, devvm, access)?)
        } else {
            None
        };
        let pane = match self.spawn_pane(sid, pid, &req.command, &cwd, req.size, vm.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                if let Some(vm) = vm {
                    std::thread::spawn(move || vm.stop());
                }
                return Err(e);
            }
        };
        let mut st = self.state();
        st.panes.insert(pid, pane);
        st.sessions.insert(
            sid,
            Session {
                id: sid,
                name: roboport_term::sanitize(&name),
                named,
                project,
                cwd,
                isolation: req.isolation,
                harness,
                tabs: vec![Tab {
                    id: tid,
                    name: "1".into(),
                    layout: Layout::Pane(pid),
                    active_pane: pid,
                    zoomed: None,
                }],
                active_tab: 0,
                created_at: now(),
                size_owner: None,
                viewport: Size::default(),
                vm,
                access,
                parent,
                depth,
                bucket: Bucket::default(),
                restartable,
                branch,
                review: ReviewState::default(),
                done: None,
                archiving: false,
                archive_next: None,
            },
        );
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(sid)
    }

    /// Kill a session, and with `with_helpers` all sessions that it started, and theirs
    pub fn kill_session(&self, profile: Profile, id: SessionId, with_helpers: bool) -> Result<()> {
        let panes: Vec<PaneId> = {
            let st = self.state();
            self.check_session(&st, profile, id)?;
            let ids = if with_helpers {
                roboport_proto::with_helpers(id, st.sessions.values().map(|s| (s.id, s.parent)))
            } else {
                vec![id]
            };
            for helper in &ids[1..] {
                self.check_session(&st, profile, *helper)?;
            }
            ids.iter().flat_map(|s| st.sessions[s].tabs.iter().flat_map(|t| layout::panes(&t.layout))).collect()
        };
        for p in panes {
            self.remove_pane(p);
        }
        Ok(())
    }

    /// Marks a session as done, or removes the mark. `hint` is true when an agent in the session asks
    pub fn mark_done(
        &self,
        profile: Profile,
        id: SessionId,
        done: bool,
        hint: bool,
        recap: Option<&str>,
    ) -> Result<()> {
        {
            let st = self.state();
            self.check_session(&st, profile, id)?;
        }
        if done {
            self.set_done(id, if hint { DoneBy::Agent } else { DoneBy::User }, recap);
        } else {
            self.remove_done(id, hint);
        }
        Ok(())
    }

    /// Sets the mark. The runner checks the text, because a VM can send anything
    pub(crate) fn set_done(&self, id: SessionId, by: DoneBy, recap: Option<&str>) {
        let recap = done::clean_recap(recap);
        let (name, notify) = {
            let mut st = self.state();
            let Some(s) = st.sessions.get_mut(&id) else { return };
            let old = s.done.as_ref().and_then(|d| d.recap.clone());
            let new = match done::mark(s.done.as_ref(), by, recap, now()) {
                Marked::Ignored => return,
                Marked::Set(m) | Marked::Updated(m) => m,
            };
            let notify = by == DoneBy::Agent && done::should_notify(old.as_deref(), new.recap.as_deref());
            let text = new.recap.clone();
            let changed = s.done.as_ref() != Some(&new);
            s.done = Some(new);
            if !changed {
                return;
            }
            let name = notify.then(|| (self.info(&st, &st.sessions[&id]).name, text));
            (name, notify)
        };
        if notify && let Some((name, Some(text))) = name {
            self.notify_done(&name, &text);
        }
        self.emit(RunnerEvent::Session(id));
        self.bump();
    }

    fn remove_done(&self, id: SessionId, hint: bool) {
        let changed = match self.state().sessions.get_mut(&id) {
            Some(s) if s.done.as_ref().is_some_and(|d| done::may_remove(d, hint)) => s.done.take().is_some(),
            _ => false,
        };
        if changed {
            self.emit(RunnerEvent::Session(id));
            self.bump();
        }
    }

    /// New work or new input ends the done state
    fn clear_done(&self, id: SessionId) {
        let changed = self.state().sessions.get_mut(&id).is_some_and(|s| s.done.take().is_some());
        if changed {
            self.emit(RunnerEvent::Session(id));
        }
    }

    /// With no IDE open, the runner shows the recap of the agent; an IDE does it when one is open
    fn notify_done(&self, name: &str, recap: &str) {
        if !self.config.ui.notifications || self.ides.load(Ordering::Relaxed) > 0 {
            return;
        }
        desktop_notify(&format!("roboport: {name}"), recap);
    }

    pub fn rename(&self, profile: Profile, id: SessionId, name: &str) -> Result<()> {
        let mut st = self.state();
        self.check_session(&st, profile, id)?;
        let name = roboport_term::sanitize(name.trim());
        if name.is_empty() {
            bail!("empty name");
        }
        let s = st.sessions.get_mut(&id).unwrap();
        s.name = name;
        s.named = true;
        drop(st);
        self.emit(RunnerEvent::Session(id));
        Ok(())
    }

    pub fn new_tab(self: &Arc<Self>, profile: Profile, sid: SessionId, cmd: Option<CommandSpec>) -> Result<()> {
        let (tid, pid, cmd, cwd, size, vm) = {
            let mut st = self.state();
            self.check_session(&st, profile, sid)?;
            let (tid, pid) = (st.next(), st.next());
            let s = &st.sessions[&sid];
            let size = s
                .tabs
                .get(s.active_tab)
                .and_then(|t| st.panes.get(&t.active_pane))
                .map(|p| p.lock().term.vt().size())
                .unwrap_or(Size::new(80, 24));
            (tid, pid, cmd.unwrap_or(CommandSpec::Shell), s.cwd.clone(), size, s.vm.clone())
        };
        let pane = self.spawn_pane(sid, pid, &cmd, &cwd, size, vm.as_ref())?;
        let mut st = self.state();
        st.panes.insert(pid, pane);
        let Some(s) = st.sessions.get_mut(&sid) else { bail!("session is gone") };
        let n = s.tabs.len() + 1;
        s.tabs.push(Tab { id: tid, name: n.to_string(), layout: Layout::Pane(pid), active_pane: pid, zoomed: None });
        s.active_tab = s.tabs.len() - 1;
        drop(st);
        self.clear_done(sid);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn split(
        self: &Arc<Self>,
        profile: Profile,
        target: PaneId,
        dir: SplitDir,
        cmd: Option<CommandSpec>,
    ) -> Result<()> {
        let (sid, pid, cmd, cwd, size, vm) = {
            let mut st = self.state();
            let (sid, _) = st.find_pane(target).context("no such pane")?;
            self.check_session(&st, profile, sid)?;
            let pid = st.next();
            let s = &st.sessions[&sid];
            let size = st.panes[&target].lock().term.vt().size();
            let half = match dir {
                SplitDir::Horizontal => Size::new(size.cols / 2, size.rows),
                SplitDir::Vertical => Size::new(size.cols, size.rows / 2),
            };
            (sid, pid, cmd.unwrap_or(CommandSpec::Shell), s.cwd.clone(), half, s.vm.clone())
        };
        let pane = self.spawn_pane(sid, pid, &cmd, &cwd, size, vm.as_ref())?;
        let mut st = self.state();
        st.panes.insert(pid, pane);
        let (sid2, tab_idx) = st.find_pane(target).context("pane is gone")?;
        let tab = &mut st.sessions.get_mut(&sid2).unwrap().tabs[tab_idx];
        layout::split(&mut tab.layout, target, dir, pid);
        tab.active_pane = pid;
        // The new pane must be visible
        tab.zoomed = None;
        drop(st);
        self.clear_done(sid);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn close_pane(&self, profile: Profile, pane: PaneId) -> Result<()> {
        self.pane_checked(profile, pane)?;
        self.remove_pane(pane);
        Ok(())
    }

    pub fn select_tab(&self, profile: Profile, sid: SessionId, index: usize) -> Result<()> {
        let mut st = self.state();
        self.check_session(&st, profile, sid)?;
        let s = st.sessions.get_mut(&sid).unwrap();
        if index < s.tabs.len() {
            s.active_tab = index;
        }
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn focus_pane(&self, profile: Profile, pane: PaneId) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_session(&st, profile, sid)?;
        let s = st.sessions.get_mut(&sid).unwrap();
        s.active_tab = tab_idx;
        let tab = &mut s.tabs[tab_idx];
        tab.active_pane = pane;
        // Another pane takes the zoom, so the focused pane stays visible
        if tab.zoomed.is_some() {
            tab.zoomed = Some(pane);
        }
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn toggle_zoom(&self, profile: Profile, pane: PaneId) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_session(&st, profile, sid)?;
        let tab = &mut st.sessions.get_mut(&sid).unwrap().tabs[tab_idx];
        tab.zoomed = if tab.zoomed.is_some() { None } else { Some(pane) };
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn resize_pane(&self, profile: Profile, pane: PaneId, dir: SplitDir, cells: i16) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_session(&st, profile, sid)?;
        let s = st.sessions.get_mut(&sid).unwrap();
        let area = Rect::new(0, 0, s.viewport.cols, s.viewport.rows);
        let tab = &mut s.tabs[tab_idx];
        if tab.zoomed.is_some() {
            bail!("unzoom the pane first");
        }
        if !layout::resize(&mut tab.layout, pane, dir, cells, area) {
            bail!("no split line to move");
        }
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn resize_split(&self, profile: Profile, first: PaneId, second: PaneId, cells: i16) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(first).context("no such pane")?;
        self.check_session(&st, profile, sid)?;
        let s = st.sessions.get_mut(&sid).unwrap();
        let area = Rect::new(0, 0, s.viewport.cols, s.viewport.rows);
        let tab = &mut s.tabs[tab_idx];
        if tab.zoomed.is_some() {
            bail!("unzoom the pane first");
        }
        if !layout::resize_between(&mut tab.layout, first, second, cells, area) {
            bail!("no split line to move");
        }
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        self.bump();
        Ok(())
    }

    pub fn input(&self, profile: Profile, pane: PaneId, ev: InputEvent) -> Result<()> {
        let pane = self.pane_checked(profile, pane)?;
        // Keys and pastes are new input; focus reports and the mouse wheel are not
        if matches!(ev, InputEvent::Key(_) | InputEvent::Paste(_)) {
            self.clear_done(pane.session);
        }
        let changed = {
            let mut p = pane.lock();
            let before = p.term.status();
            let bytes = p.term.input(ev);
            if !bytes.is_empty() {
                p.backend.write(pane.id, &bytes)?;
            }
            p.generation += 1;
            before != p.term.status()
        };
        if changed {
            self.emit(RunnerEvent::Session(pane.session));
        }
        self.bump();
        Ok(())
    }

    /// Puts a pasted image into the VM of the pane, then pastes the file path, which Claude reads as an image
    pub fn paste_image(&self, profile: Profile, pane: PaneId, png: Vec<u8>) -> Result<()> {
        const MAX_IMAGE: usize = 10 * 1024 * 1024;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        anyhow::ensure!(png.len() <= MAX_IMAGE, "the image is larger than 10 MiB");
        anyhow::ensure!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "the clipboard image is not a PNG");
        let p = self.pane_checked(profile, pane)?;
        let vm = match &p.lock().backend {
            Backend::Vm(vm) => Arc::clone(vm),
            Backend::Local(_) => bail!("image paste is only for DevVM panes"),
        };
        let path = format!("{}/.cache/roboport/paste-{}.png", vm::GUEST_HOME, NEXT.fetch_add(1, Ordering::Relaxed));
        vm.write_file(&path, png);
        self.input(profile, pane, InputEvent::Paste(path))
    }

    pub fn scroll(&self, profile: Profile, pane: PaneId, delta: i32) -> Result<()> {
        let pane = self.pane_checked(profile, pane)?;
        let mut p = pane.lock();
        p.term.scroll(delta);
        p.generation += 1;
        drop(p);
        self.bump();
        Ok(())
    }

    /// Run a search action on a pane and mark it for redraw
    fn with_term(&self, profile: Profile, pane: PaneId, f: impl FnOnce(&mut PaneTerm)) -> Result<()> {
        let pane = self.pane_checked(profile, pane)?;
        let mut p = pane.lock();
        f(&mut p.term);
        p.generation += 1;
        drop(p);
        self.bump();
        Ok(())
    }

    pub fn search(&self, profile: Profile, pane: PaneId, query: &str) -> Result<()> {
        self.with_term(profile, pane, |t| t.search(query))
    }

    pub fn search_step(&self, profile: Profile, pane: PaneId, forward: bool) -> Result<()> {
        self.with_term(profile, pane, |t| t.search_step(forward))
    }

    pub fn search_end(&self, profile: Profile, pane: PaneId) -> Result<()> {
        self.with_term(profile, pane, |t| t.search_end())
    }

    pub fn capture(&self, profile: Profile, sid: SessionId) -> Result<Vec<String>> {
        let st = self.state();
        self.check_session(&st, profile, sid)?;
        let s = &st.sessions[&sid];
        let tab = s.tabs.get(s.active_tab).context("session has no tab")?;
        let pane = st.panes.get(&tab.active_pane).context("no active pane")?;
        let p = pane.lock();
        let vt = p.term.vt();
        let lines = (0..vt.size().rows)
            .map(|r| {
                vt.line(r)
                    .iter()
                    .filter(|c| c.flags & flags::WIDE_SPACER == 0)
                    .map(|c| match &c.extra {
                        Some(x) => format!("{}{x}", c.ch),
                        None => c.ch.to_string(),
                    })
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        Ok(lines)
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
        let vms: Vec<Arc<VmHandle>> = self.state().sessions.values_mut().filter_map(|s| s.vm.take()).collect();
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

    // ---- saved sessions ----

    /// The conversation id that a hook reported, from the first pane that has one.
    /// A DevVM session has no use for it: its disk is gone after a stop
    fn conversation_id(&self, st: &State, s: &Session) -> Option<String> {
        if s.isolation == Isolation::DevVm {
            return None;
        }
        s.tabs
            .iter()
            .flat_map(|t| layout::panes(&t.layout))
            .find_map(|id| st.panes.get(&id).and_then(|p| p.lock().term.claude_session().map(str::to_owned)))
    }

    fn snapshot(&self) -> Vec<SavedSession> {
        let st = self.state();
        st.sessions
            .values()
            .filter(|s| s.parent.is_none() && (s.restartable || s.isolation == Isolation::DevVm))
            .map(|s| self.saved_of(&st, s))
            .collect()
    }

    fn saved_of(&self, st: &State, s: &Session) -> SavedSession {
        SavedSession {
            name: s.name.clone(),
            named: s.named,
            cwd: s.cwd.clone(),
            harness: s.harness.clone(),
            tabs: s.tabs.iter().map(|t| t.name.clone()).collect(),
            devvm: s.isolation == Isolation::DevVm,
            branch: s.branch.clone(),
            claude_session: self.conversation_id(st, s),
        }
    }

    /// Writes the session list if it changed; the daemon calls this every second
    pub fn save_if_changed(&self) {
        self.saved.save_live(|| self.snapshot());
    }

    /// The offer has names and folders of naked sessions, so only the owner can read it
    pub fn saved_list(&self, profile: Profile) -> Result<Vec<SavedInfo>> {
        if profile != Profile::Owner {
            bail!("only the owner can list saved sessions");
        }
        Ok(self.saved.list(&self.config))
    }

    /// Starts saved sessions again; `ids` empty means all that can restart
    pub fn restore_saved(self: &Arc<Self>, profile: Profile, ids: &[u64]) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can restore sessions");
        }
        let failed = self.saved.restore(ids, |s| self.restore_one(s).map(|_| ()), || self.snapshot());
        if !failed.is_empty() {
            bail!("cannot restore {}", failed.join("; "));
        }
        Ok(())
    }

    /// The harness has `resume_args`, so one conversation can start again
    fn can_resume_id(&self, harness: &str) -> bool {
        self.config.harness.get(harness).is_some_and(|h| !h.resume_args.is_empty())
    }

    fn restore_one(self: &Arc<Self>, s: &SavedSession) -> Result<SessionId> {
        let command = match (&s.harness, &s.claude_session) {
            (Some(name), Some(id)) if self.can_resume_id(name) => {
                CommandSpec::ResumeId { name: name.clone(), id: id.clone() }
            }
            (Some(name), _) => CommandSpec::Resume { name: name.clone() },
            (None, _) => CommandSpec::Shell,
        };
        let sid = self.create_session(
            Profile::Owner,
            CreateSession {
                name: s.named.then(|| s.name.clone()),
                cwd: Some(s.cwd.clone()),
                command,
                isolation: Isolation::Naked,
                size: Size::new(80, 24),
            },
        )?;
        for _ in s.tabs.iter().skip(1) {
            self.new_tab(Profile::Owner, sid, None)?;
        }
        let mut st = self.state();
        let session = st.sessions.get_mut(&sid).context("session is gone")?;
        for (tab, name) in session.tabs.iter_mut().zip(&s.tabs) {
            tab.name = name.clone();
        }
        session.active_tab = 0;
        drop(st);
        self.emit(RunnerEvent::Session(sid));
        Ok(sid)
    }

    // ---- archive ----

    /// The records hold names and folders of naked sessions, so only the owner can use them
    fn owner_only(profile: Profile, what: &str) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can {what} archived sessions");
        }
        Ok(())
    }

    pub fn archive_list(&self, profile: Profile) -> Result<Vec<ArchiveInfo>> {
        Self::owner_only(profile, "list")?;
        Ok(self.saved.archive_list(&self.config, false))
    }

    pub fn archive_show(&self, profile: Profile, id: u64) -> Result<ArchiveInfo> {
        Self::owner_only(profile, "show")?;
        let rec = self.saved.archive_get(id).with_context(|| format!("no archive record {id}"))?;
        Ok(rec.info(&self.config, true))
    }

    /// Starts the session of a record again. A DevVM record cannot start: its disk is gone
    pub fn archive_restore(self: &Arc<Self>, profile: Profile, id: u64) -> Result<SessionId> {
        Self::owner_only(profile, "restore")?;
        self.saved.restore_archive(
            id,
            |rec| {
                if rec.session.devvm {
                    match &rec.session.branch {
                        Some(b) => {
                            bail!("lost (DevVM): the VM disk is deleted; the branch {b} in your repo has the commits")
                        }
                        None => bail!("lost (DevVM): the VM disk is deleted and the session had no branch"),
                    }
                }
                self.restore_one(&rec.session)
            },
            || self.snapshot(),
        )
    }

    pub fn archive_remove(&self, profile: Profile, id: u64) -> Result<Vec<ArchiveInfo>> {
        Self::owner_only(profile, "remove")?;
        if !self.saved.remove_archive(id) {
            bail!("no archive record {id}");
        }
        Ok(self.saved.archive_list(&self.config, false))
    }

    /// Keeps a record of the session, then stops it. This does not check any rule: the caller must
    /// have checked that the session is done and that nothing is lost. A failed write stops nothing
    pub(crate) fn archive_now(&self, sid: SessionId) -> Result<u64> {
        let (saved, recap) = {
            let st = self.state();
            let s = st.sessions.get(&sid).context("no such session")?;
            (self.saved_of(&st, s), s.done.as_ref().and_then(|d| d.recap.clone()))
        };
        let screen = saved::trim_screen(self.capture(Profile::Owner, sid).unwrap_or_default());
        let id = self.saved.add_archive(saved, recap, screen, now()).context("cannot write the archive record")?;
        if let Err(e) = self.kill_session(Profile::Owner, sid, false) {
            self.saved.remove_archive(id);
            return Err(e);
        }
        Ok(id)
    }

    // ---- archive timer ----

    /// What the archive rules need to know about a session. `attached` is read only when asked
    fn facts(&self, st: &State, s: &Session, with_attached: bool) -> Facts {
        let attached =
            with_attached && self.viewers.lock().unwrap_or_else(|e| e.into_inner()).values().any(|v| *v == s.id);
        let mut status = AgentStatus::Idle;
        let mut any = false;
        for id in s.tabs.iter().flat_map(|t| layout::panes(&t.layout)) {
            if let Some(pane) = st.panes.get(&id) {
                let ps = pane.lock().term.status();
                status = if any { status.max(ps) } else { ps };
                any = true;
            }
        }
        Facts {
            confirmed_done_at: s.done.as_ref().filter(|d| d.by.confirmed()).map(|d| d.at),
            attached,
            status,
            helpers: st.sessions.values().filter(|c| c.parent == Some(s.id)).count(),
            is_helper: s.parent.is_some(),
            devvm: s.isolation == Isolation::DevVm,
            has_repo: s.vm.as_ref().is_some_and(|v| v.repo.is_some()),
        }
    }

    fn step_now(&self, sid: SessionId) -> Step {
        let st = self.state();
        match st.sessions.get(&sid) {
            Some(s) => archive::decide(&self.facts(&st, s, true), now(), self.config.runner.archive_after),
            None => Step::Wait,
        }
    }

    /// The daemon calls this every second. It starts at most one archive job, and a session that was not
    /// safe is asked again after a minute only
    pub fn archive_tick(self: &Arc<Self>) {
        let after = self.config.runner.archive_after;
        if after == 0 {
            return;
        }
        let due = {
            let mut st = self.state();
            let t = Instant::now();
            let found = st.sessions.values().find_map(|s| {
                if s.archiving || s.archive_next.is_some_and(|n| n > t) {
                    return None;
                }
                match archive::decide(&self.facts(&st, s, true), now(), after) {
                    Step::Wait => None,
                    step => Some((s.id, step)),
                }
            });
            if let Some((sid, _)) = found {
                st.sessions.get_mut(&sid).unwrap().archiving = true;
            }
            found
        };
        if let Some((sid, step)) = due {
            let r = Arc::clone(self);
            tokio::spawn(async move {
                let res = r.archive_job(sid, step).await;
                if let Err(e) = &res {
                    tracing::info!(session = sid, "not archived: {e}");
                }
                if let Some(s) = r.state().sessions.get_mut(&sid) {
                    s.archiving = false;
                    s.archive_next = res.is_err().then(|| Instant::now() + archive::RETRY_AFTER);
                }
            });
        }
    }

    async fn archive_job(self: &Arc<Self>, sid: SessionId, step: Step) -> Result<()> {
        if step == Step::CheckBranch {
            let res = self.check_branch(Profile::Owner, sid).await;
            let (u, d) = (res.as_ref().ok().map(|b| b.unfetched), res.as_ref().ok().map(|b| b.dirty));
            // The warning in the sidebar comes from these numbers
            self.store_unfetched(sid, u, d);
            archive::judge(res.ok()).map_err(anyhow::Error::msg)?;
        }
        // Nothing may have changed while the VM answered
        if self.step_now(sid) == Step::Wait {
            bail!("the session changed");
        }
        let r = Arc::clone(self);
        let id = tokio::task::spawn_blocking(move || r.archive_now(sid)).await??;
        tracing::info!(session = sid, record = id, "archived a done session");
        Ok(())
    }

    pub fn dismiss_saved(&self, profile: Profile) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can dismiss saved sessions");
        }
        self.saved.dismiss();
        Ok(())
    }

    // ---- agent API ----

    /// A request from `roboport-agent` in the VM of session `sid`
    fn agent_request(self: &Arc<Self>, sid: SessionId, guest_id: u64, data: &[u8]) {
        let Some(vm) = self.state().sessions.get(&sid).and_then(|s| s.vm.clone()) else { return };
        if let Some(reply) = self.agent_dispatch(sid, guest_id, &vm, data) {
            vm.agent_reply(guest_id, to_payload(&reply));
        }
    }

    /// None when the answer waits for the user
    fn agent_dispatch(
        self: &Arc<Self>,
        sid: SessionId,
        guest_id: u64,
        vm: &Arc<VmHandle>,
        data: &[u8],
    ) -> Option<AgentReply> {
        let mut st = self.state();
        if !st.sessions.get_mut(&sid)?.bucket.take(Instant::now()) {
            return Some(AgentReply::Denied("too many requests, wait a few seconds".into()));
        }
        let req = match from_payload::<AgentRequest>(data) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(session = sid, "agent request: {e}");
                return Some(AgentReply::Error(e.to_string()));
            }
        };
        let s = st.sessions.get(&sid)?;
        Some(match req {
            AgentRequest::Whoami => AgentReply::Ok(AgentOk::Whoami {
                session: sid,
                name: self.info(&st, s).name,
                access: agent::access_info(s.access.as_ref()?),
            }),
            AgentRequest::ListChildren => AgentReply::Ok(AgentOk::Children(
                st.sessions
                    .values()
                    .filter(|c| c.parent == Some(sid))
                    .map(|c| {
                        let i = self.info(&st, c);
                        ChildInfo { id: i.id, name: i.name, status: i.status }
                    })
                    .collect(),
            )),
            AgentRequest::KillChild(id) => {
                if st.sessions.get(&id).is_none_or(|c| c.parent != Some(sid)) {
                    return Some(AgentReply::Denied("not a session that you started".into()));
                }
                drop(st);
                match self.kill_session(Profile::Owner, id, true) {
                    Ok(()) => AgentReply::Ok(AgentOk::Killed),
                    Err(e) => AgentReply::Error(format!("{e:#}")),
                }
            }
            AgentRequest::Done { recap } => {
                drop(st);
                self.set_done(sid, DoneBy::Agent, recap.as_deref());
                AgentReply::Ok(AgentOk::Done)
            }
            AgentRequest::CreateSession(c) => {
                drop(st);
                return self.agent_create(sid, guest_id, vm, c);
            }
        })
    }

    fn agent_create(
        self: &Arc<Self>,
        sid: SessionId,
        guest_id: u64,
        vm: &Arc<VmHandle>,
        c: roboport_proto::agent::AgentCreate,
    ) -> Option<AgentReply> {
        let deny = |m: &str| Some(AgentReply::Denied(m.into()));
        let mut st = self.state();
        let s = st.sessions.get(&sid)?;
        let parent_access = s.access.clone()?;
        let parent_name = self.info(&st, s).name;
        if s.depth + 1 > agent::MAX_DEPTH {
            return deny("helpers of this session cannot start more sessions (depth limit)");
        }
        if st.sessions.values().filter(|c| c.parent == Some(sid)).count() >= agent::MAX_CHILDREN {
            return deny("this session has started the maximum number of sessions");
        }
        let plan = match agent::plan_child(&self.config, &parent_access, c) {
            Ok(p) => p,
            Err(refusal) => return Some(refusal.into()),
        };
        if plan.wider.is_empty() {
            drop(st);
            return Some(self.create_child(sid, plan));
        }
        if st.approvals.values().any(|a| a.info.session == sid) {
            return deny("this session already waits for an approval");
        }
        let (title, lines) = agent::approval_lines(&parent_name, &parent_access, &plan);
        let id = st.next();
        let info = ApprovalInfo { id, session: sid, title, lines };
        st.approvals.insert(id, Approval { info: info.clone(), guest_id, plan, vm: Arc::clone(vm) });
        drop(st);
        tracing::info!(session = sid, "agent asks for more access, approval {id}");
        self.emit(RunnerEvent::Approval(info));
        if self.ides.load(Ordering::Relaxed) == 0 {
            desktop_notify(
                &format!("roboport: {parent_name}"),
                "a DevVM asks for more access; open the IDE to approve or deny",
            );
        }
        let runner = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(agent::APPROVAL_TIMEOUT)).await;
            if let Some(r) = runner.upgrade() {
                r.answer(id, false, "no answer from the user in 5 minutes");
            }
        });
        None
    }

    /// A naked session with a parent, for tests (real helper sessions need a VM)
    #[cfg(test)]
    pub(crate) fn create_helper_for_test(self: &Arc<Self>, parent: SessionId, cmd: &str) -> Result<SessionId> {
        let depth = self.state().sessions.get(&parent).context("no such parent")?.depth + 1;
        let req = CreateSession {
            name: None,
            cwd: Some("/".into()),
            command: CommandSpec::Argv(vec!["sh".into(), "-c".into(), cmd.into()]),
            isolation: Isolation::Naked,
            size: Size::new(40, 10),
        };
        let access = Access::from_config(&self.config.devvm);
        self.create_inner(req, Profile::Owner, Some(ChildCtx { access, parent, depth }))
    }

    fn create_child(self: &Arc<Self>, parent: SessionId, plan: ChildPlan) -> AgentReply {
        let (depth, cwd) = {
            let st = self.state();
            match st.sessions.get(&parent) {
                Some(s) => (s.depth + 1, s.cwd.clone()),
                None => return AgentReply::Denied("the asking session is gone".into()),
            }
        };
        let req = CreateSession {
            name: Some(plan.name),
            cwd: Some(cwd),
            command: plan.command,
            isolation: Isolation::DevVm,
            size: Size::new(80, 24),
        };
        match self.create_inner(req, Profile::Owner, Some(ChildCtx { access: plan.access, parent, depth })) {
            Ok(id) => {
                tracing::info!(session = parent, "agent started session {id}");
                AgentReply::Ok(AgentOk::Created(id))
            }
            Err(e) => AgentReply::Error(format!("{e:#}")),
        }
    }

    /// Approval requests that wait, for a new IDE
    pub fn approvals(&self, profile: Profile) -> Vec<ApprovalInfo> {
        if profile != Profile::Owner {
            return Vec::new();
        }
        self.state().approvals.values().map(|a| a.info.clone()).collect()
    }

    /// The user answers an approval prompt
    pub fn approve(self: &Arc<Self>, profile: Profile, id: u64, allow: bool) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can answer approvals");
        }
        self.answer(id, allow, "the user denied the request");
        Ok(())
    }

    fn answer(self: &Arc<Self>, id: u64, allow: bool, why: &str) {
        let Some(a) = self.state().approvals.remove(&id) else { return };
        self.emit(RunnerEvent::ApprovalDone(id));
        tracing::info!(session = a.info.session, "approval {id}: {}", if allow { "approved" } else { why });
        let reply = if allow { self.create_child(a.info.session, a.plan) } else { AgentReply::Denied(why.into()) };
        a.vm.agent_reply(a.guest_id, to_payload(&reply));
    }

    // ---- rendering ----

    pub fn attach(&self, profile: Profile, view: &View) -> Result<()> {
        let mut st = self.state();
        self.check_session(&st, profile, view.session)?;
        let s = st.sessions.get_mut(&view.session).unwrap();
        s.size_owner = Some(view.conn);
        s.viewport = view.viewport;
        drop(st);
        self.viewers.lock().unwrap_or_else(|e| e.into_inner()).insert(view.conn, view.session);
        self.bump();
        Ok(())
    }

    /// A connection no longer shows a session
    pub fn detach(&self, conn: u64) {
        self.viewers.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    }

    /// Changed lines of the visible panes. None when the session is gone
    pub fn render(&self, view: &mut View) -> Option<Vec<PaneUpdate>> {
        let st = self.state();
        let s = st.sessions.get(&view.session)?;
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
                out.push(PaneUpdate { pane: id, size, lines, cursor, display_offset: offset, search: search.clone() });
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
fn line_weight(cells: &[roboport_proto::Cell]) -> usize {
    cells.iter().map(|c| 16 + c.link.as_ref().map_or(0, String::len) + c.extra.as_ref().map_or(0, String::len)).sum()
}

/// Cuts the changed lines into groups that fit in one frame. Each group is a full update
fn split_lines(lines: Vec<(u16, Vec<roboport_proto::Cell>)>) -> Vec<Vec<(u16, Vec<roboport_proto::Cell>)>> {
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

/// Dim status line written into the panes of a starting VM
fn vm_note(text: &str) -> Vec<u8> {
    format!("\x1b[2mroboport: {}\x1b[0m\r\n", roboport_term::sanitize(text)).into_bytes()
}

async fn route_vm_events(runner: std::sync::Weak<Runner>, sid: SessionId, mut rx: mpsc::UnboundedReceiver<VmEvent>) {
    let mut ready = false;
    while let Some(ev) = rx.recv().await {
        let Some(r) = runner.upgrade() else { return };
        match ev {
            VmEvent::Log(line) if !ready => {
                for p in r.session_panes(sid) {
                    r.feed(&p, &vm_note(&line));
                }
            }
            VmEvent::Log(_) => {}
            VmEvent::Ready => ready = true,
            VmEvent::Output { id, data } => {
                if let Some(p) = r.session_pane(sid, id) {
                    r.feed(&p, &data);
                }
            }
            VmEvent::Exited { id, code } => {
                if let Some(p) = r.session_pane(sid, id) {
                    tokio::task::spawn_blocking(move || r.finish_pane(&p, code));
                }
            }
            VmEvent::Error { id, msg } => {
                tracing::warn!(session = sid, "guest: {msg}");
                if let Some(p) = id.and_then(|id| r.session_pane(sid, id)) {
                    r.feed(&p, &vm_note(&msg));
                }
            }
            VmEvent::Agent { id, data } => r.agent_request(sid, id, &data),
            VmEvent::Proxy(e) => {
                let verdict = if e.allowed { "allow" } else { "deny" };
                tracing::info!(session = sid, "egress {verdict} {}:{} {}", e.host, e.port, e.reason);
            }
            VmEvent::Stopped(why) => {
                r.vm_stopped(sid);
                for p in r.session_panes(sid) {
                    r.feed(&p, &vm_note(&format!("VM stopped: {why}")));
                    let r2 = Arc::clone(&r);
                    tokio::task::spawn_blocking(move || r2.finish_pane(&p, -1));
                }
                return;
            }
        }
    }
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
