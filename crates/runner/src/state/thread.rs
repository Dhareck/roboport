//! Threads: create, kill, rename, tabs, splits and the done mark

use super::*;

impl Runner {
    // ---- commands ----

    pub fn create_thread(self: &Arc<Self>, profile: Profile, req: CreateThread) -> Result<ThreadId> {
        policy::may_create(profile, req.isolation).map_err(anyhow::Error::msg)?;
        self.create_inner(req, profile, None)
    }

    /// The parent of a thread that the owner starts from a pane: only a thread that exists.
    /// It is for the sidebar tree only: it gives no access, and the child starts at depth 0,
    /// so its agent can start as many levels of helpers as a top level thread
    pub(crate) fn tree_parent(&self, profile: Profile, parent: Option<ThreadId>) -> Option<ThreadId> {
        let st = self.state();
        parent.filter(|_| profile == Profile::Owner).filter(|p| st.threads.contains_key(p))
    }

    pub(super) fn create_inner(
        self: &Arc<Self>,
        req: CreateThread,
        profile: Profile,
        child: Option<ChildCtx>,
    ) -> Result<ThreadId> {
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
        let helper = child.is_some();
        let (access, parent, depth) = match child {
            Some(c) => (Some(c.access), Some(c.parent), c.depth),
            None => {
                let (parent, depth) = (self.tree_parent(profile, req.parent), 0);
                let access = if req.isolation == Isolation::DevVm {
                    let base = Access::from_config(&self.config.devvm);
                    let access =
                        policy::project_access(profile, &base, Access::from_config(&devvm), settings_name.as_deref())
                            .map_err(anyhow::Error::msg)?;
                    Some(access)
                } else {
                    None
                };
                (access, parent, depth)
            }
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
                // Thread ids start again at 1 with each runner, and a fetch replaces the host branch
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
        st.threads.insert(
            sid,
            Thread {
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
                helper,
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
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(sid)
    }

    /// Kill a thread, and with `with_helpers` all threads that it started, and theirs
    pub fn kill_thread(&self, profile: Profile, id: ThreadId, with_helpers: bool) -> Result<()> {
        self.kill_where(profile, id, with_helpers, |_| true)
    }

    /// Kill a helper and its own helpers. Threads that the owner started under them stay:
    /// the agent API must not reach them
    pub(crate) fn kill_helper(&self, id: ThreadId) -> Result<()> {
        self.kill_where(Profile::Owner, id, true, |s| s.helper)
    }

    /// `edge` says which children `with_helpers` follows
    fn kill_where(&self, profile: Profile, id: ThreadId, with_helpers: bool, edge: fn(&Thread) -> bool) -> Result<()> {
        let panes: Vec<PaneId> = {
            let st = self.state();
            self.check_thread(&st, profile, id)?;
            let ids = if with_helpers {
                roboport_proto::with_helpers(id, st.threads.values().filter(|s| edge(s)).map(|s| (s.id, s.parent)))
            } else {
                vec![id]
            };
            for helper in &ids[1..] {
                self.check_thread(&st, profile, *helper)?;
            }
            ids.iter().flat_map(|s| st.threads[s].tabs.iter().flat_map(|t| layout::panes(&t.layout))).collect()
        };
        for p in panes {
            self.remove_pane(p);
        }
        Ok(())
    }

    /// Marks a thread as done, or removes the mark. `hint` is true when an agent in the thread asks
    pub fn mark_done(&self, profile: Profile, id: ThreadId, done: bool, hint: bool, recap: Option<&str>) -> Result<()> {
        {
            let st = self.state();
            self.check_thread(&st, profile, id)?;
        }
        if done {
            self.set_done(id, if hint { DoneBy::Agent } else { DoneBy::User }, recap);
        } else {
            self.remove_done(id, hint);
        }
        Ok(())
    }

    /// Sets the mark. The runner checks the text, because a VM can send anything
    pub(crate) fn set_done(&self, id: ThreadId, by: DoneBy, recap: Option<&str>) {
        let recap = done::clean_recap(recap);
        let (name, notify) = {
            let mut st = self.state();
            let Some(s) = st.threads.get_mut(&id) else { return };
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
            let name = notify.then(|| (self.info(&st, &st.threads[&id]).name, text));
            (name, notify)
        };
        if notify && let Some((name, Some(text))) = name {
            self.notify_done(&name, &text);
        }
        self.emit(RunnerEvent::Thread(id));
        self.bump();
    }

    pub(super) fn remove_done(&self, id: ThreadId, hint: bool) {
        let changed = match self.state().threads.get_mut(&id) {
            Some(s) if s.done.as_ref().is_some_and(|d| done::may_remove(d, hint)) => s.done.take().is_some(),
            _ => false,
        };
        if changed {
            self.emit(RunnerEvent::Thread(id));
            self.bump();
        }
    }

    /// New work or new input ends the done state
    pub(super) fn clear_done(&self, id: ThreadId) {
        let changed = self.state().threads.get_mut(&id).is_some_and(|s| s.done.take().is_some());
        if changed {
            self.emit(RunnerEvent::Thread(id));
        }
    }

    /// With no IDE open, the runner shows the recap of the agent; an IDE does it when one is open
    pub(super) fn notify_done(&self, name: &str, recap: &str) {
        if !self.config.ui.notifications || self.ides.load(Ordering::Relaxed) > 0 {
            return;
        }
        desktop_notify(&format!("roboport: {name}"), recap);
    }

    pub fn rename(&self, profile: Profile, id: ThreadId, name: &str) -> Result<()> {
        let mut st = self.state();
        self.check_thread(&st, profile, id)?;
        let name = roboport_term::sanitize(name.trim());
        if name.is_empty() {
            bail!("empty name");
        }
        let s = st.threads.get_mut(&id).unwrap();
        s.name = name;
        s.named = true;
        drop(st);
        self.emit(RunnerEvent::Thread(id));
        Ok(())
    }

    pub fn new_tab(self: &Arc<Self>, profile: Profile, sid: ThreadId, cmd: Option<CommandSpec>) -> Result<()> {
        let (tid, pid, cmd, cwd, size, vm) = {
            let mut st = self.state();
            self.check_thread(&st, profile, sid)?;
            let (tid, pid) = (st.next(), st.next());
            let s = &st.threads[&sid];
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
        let Some(s) = st.threads.get_mut(&sid) else { bail!("thread is gone") };
        let n = s.tabs.len() + 1;
        s.tabs.push(Tab { id: tid, name: n.to_string(), layout: Layout::Pane(pid), active_pane: pid, zoomed: None });
        s.active_tab = s.tabs.len() - 1;
        drop(st);
        self.clear_done(sid);
        self.emit(RunnerEvent::Thread(sid));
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
            self.check_thread(&st, profile, sid)?;
            let pid = st.next();
            let s = &st.threads[&sid];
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
        let tab = &mut st.threads.get_mut(&sid2).unwrap().tabs[tab_idx];
        layout::split(&mut tab.layout, target, dir, pid);
        tab.active_pane = pid;
        // The new pane must be visible
        tab.zoomed = None;
        drop(st);
        self.clear_done(sid);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn close_pane(&self, profile: Profile, pane: PaneId) -> Result<()> {
        self.pane_checked(profile, pane)?;
        self.remove_pane(pane);
        Ok(())
    }

    pub fn select_tab(&self, profile: Profile, sid: ThreadId, index: usize) -> Result<()> {
        let mut st = self.state();
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        if index < s.tabs.len() {
            s.active_tab = index;
        }
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn move_tab(&self, profile: Profile, sid: ThreadId, from: usize, to: usize) -> Result<()> {
        let mut st = self.state();
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        let n = s.tabs.len();
        if from >= n || to >= n || from == to {
            return Ok(());
        }
        let tab = s.tabs.remove(from);
        s.tabs.insert(to, tab);
        s.active_tab = if s.active_tab == from {
            to
        } else if from < s.active_tab && s.active_tab <= to {
            s.active_tab - 1
        } else if to <= s.active_tab && s.active_tab < from {
            s.active_tab + 1
        } else {
            s.active_tab
        };
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn swap_tabs(&self, profile: Profile, sid: ThreadId, a: usize, b: usize) -> Result<()> {
        let mut st = self.state();
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        let n = s.tabs.len();
        if a >= n || b >= n || a == b {
            return Ok(());
        }
        s.tabs.swap(a, b);
        if s.active_tab == a {
            s.active_tab = b;
        } else if s.active_tab == b {
            s.active_tab = a;
        }
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn focus_pane(&self, profile: Profile, pane: PaneId) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        s.active_tab = tab_idx;
        let tab = &mut s.tabs[tab_idx];
        tab.active_pane = pane;
        // Another pane takes the zoom, so the focused pane stays visible
        if tab.zoomed.is_some() {
            tab.zoomed = Some(pane);
        }
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn toggle_zoom(&self, profile: Profile, pane: PaneId) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_thread(&st, profile, sid)?;
        let tab = &mut st.threads.get_mut(&sid).unwrap().tabs[tab_idx];
        tab.zoomed = if tab.zoomed.is_some() { None } else { Some(pane) };
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn resize_pane(&self, profile: Profile, pane: PaneId, dir: SplitDir, cells: i16) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(pane).context("no such pane")?;
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        let area = Rect::new(0, 0, s.viewport.cols, s.viewport.rows);
        let tab = &mut s.tabs[tab_idx];
        if tab.zoomed.is_some() {
            bail!("unzoom the pane first");
        }
        if !layout::resize(&mut tab.layout, pane, dir, cells, area) {
            bail!("no split line to move");
        }
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }

    pub fn resize_split(&self, profile: Profile, first: PaneId, second: PaneId, cells: i16) -> Result<()> {
        let mut st = self.state();
        let (sid, tab_idx) = st.find_pane(first).context("no such pane")?;
        self.check_thread(&st, profile, sid)?;
        let s = st.threads.get_mut(&sid).unwrap();
        let area = Rect::new(0, 0, s.viewport.cols, s.viewport.rows);
        let tab = &mut s.tabs[tab_idx];
        if tab.zoomed.is_some() {
            bail!("unzoom the pane first");
        }
        if !layout::resize_between(&mut tab.layout, first, second, cells, area) {
            bail!("no split line to move");
        }
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        self.bump();
        Ok(())
    }
}
