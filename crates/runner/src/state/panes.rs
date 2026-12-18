//! Panes: starting programs, reading their output, input, scroll, search

use super::*;
use roboport_core::config::Hooks;

impl Runner {
    // ---- spawning ----

    pub(super) fn resolve(&self, cmd: &CommandSpec, in_vm: bool) -> Result<Resolved> {
        Ok(match cmd {
            CommandSpec::Shell if in_vm => (
                ["/bin/sh", "-c", "command -v bash >/dev/null && exec bash -l; exec sh -l"].map(String::from).to_vec(),
                Vec::new(),
                true,
            ),
            CommandSpec::Shell => (vec![self.config.shell()], Vec::new(), true),
            CommandSpec::Argv(argv) if !argv.is_empty() => (argv.clone(), Vec::new(), false),
            CommandSpec::Argv(_) => bail!("empty command"),
            CommandSpec::Harness { name, prompt } => {
                self.resolve_harness(name, prompt.as_deref(), Resume::No, in_vm)?
            }
            CommandSpec::Resume { name } => self.resolve_harness(name, None, Resume::Last, in_vm)?,
            CommandSpec::ResumeId { name, id } => self.resolve_harness(name, None, Resume::Id(id), in_vm)?,
        })
    }

    pub(super) fn resolve_harness(
        &self,
        name: &str,
        prompt: Option<&str>,
        resume: Resume,
        in_vm: bool,
    ) -> Result<Resolved> {
        let h = self.config.harness.get(name).with_context(|| format!("unknown harness '{name}'"))?;
        let mut argv = h.command.clone();
        argv = match h.hooks() {
            Some(Hooks::Claude) => crate::claude_hooks::wrap(argv),
            Some(Hooks::Pi) => crate::pi_hooks::wrap(argv, in_vm),
            None => argv,
        };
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

    pub(super) fn spawn_pane(
        self: &Arc<Self>,
        thread: ThreadId,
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
        env.push(("ROBOPORT_THREAD".into(), thread.to_string()));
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
            thread,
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

    pub(super) fn read_loop(self: Arc<Self>, pane: Arc<Pane>, mut reader: Box<dyn Read + Send>) {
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
                changed.push(pane.thread);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        for sid in changed {
            self.emit(RunnerEvent::Thread(sid));
        }
    }

    /// Program output into the pane emulator
    pub(super) fn feed(&self, pane: &Arc<Pane>, bytes: &[u8]) {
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
        if turn_ended && let Some(s) = self.state().threads.get_mut(&pane.thread) {
            s.review.stale = true;
        }
        if new_work {
            self.clear_done(pane.thread);
        }
        pane.last_activity.store(now(), Ordering::Relaxed);
        if let Some(status) = waiting {
            let text = events.iter().find_map(|e| match e {
                TermEvent::Notify { title, body } => {
                    Some(if body.trim().is_empty() { title.clone() } else { body.clone() })
                }
                _ => None,
            });
            self.notify_waiting(pane.thread, status, text);
        }
        for ev in events {
            match ev {
                TermEvent::Notify { title, body } => {
                    self.emit(RunnerEvent::Notify { thread: pane.thread, pane: pane.id, title, body })
                }
                // Only the focused pane may copy: a pane in the background or in another tab cannot change the clipboard
                TermEvent::ClipboardStore(text) if self.is_active_pane(pane) => {
                    self.emit(RunnerEvent::Clipboard { thread: pane.thread, text })
                }
                TermEvent::ClipboardStore(_) => {}
                TermEvent::Done => self.set_done(pane.thread, DoneBy::Agent, None),
                TermEvent::PtyWrite(_) => {}
            }
        }
        if changed {
            self.emit(RunnerEvent::Thread(pane.thread));
        }
        self.bump();
    }

    /// The focused pane of the shown tab of its thread
    pub(super) fn is_active_pane(&self, pane: &Pane) -> bool {
        let st = self.state();
        st.threads.get(&pane.thread).and_then(|s| s.tabs.get(s.active_tab)).is_some_and(|t| t.active_pane == pane.id)
    }

    pub(super) fn pane_exited(&self, pane: &Arc<Pane>) {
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

    pub(super) fn finish_pane(&self, pane: &Arc<Pane>, code: i32) {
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
            self.emit(RunnerEvent::Thread(pane.thread));
            self.bump();
        }
    }

    /// Remove a pane from its tab; drops empty tabs and threads
    pub(super) fn remove_pane(&self, pane_id: PaneId) {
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
        let thread = st.threads.get_mut(&sid).unwrap();
        let tab = thread.tabs.remove(tab_idx);
        let zoomed = tab.zoomed.filter(|z| *z != pane_id);
        match layout::remove(tab.layout, pane_id) {
            Some(new_layout) => {
                let active = if tab.active_pane == pane_id { layout::panes(&new_layout)[0] } else { tab.active_pane };
                thread.tabs.insert(
                    tab_idx,
                    Tab { id: tab.id, name: tab.name, layout: new_layout, active_pane: active, zoomed },
                );
            }
            None => {
                // Tabs after the removed one move one place to the left
                if tab_idx < thread.active_tab {
                    thread.active_tab -= 1;
                }
                if thread.active_tab >= thread.tabs.len() {
                    thread.active_tab = thread.tabs.len().saturating_sub(1);
                }
            }
        }
        if thread.tabs.is_empty() {
            let removed = st.threads.remove(&sid);
            let stale: Vec<u64> =
                st.approvals.iter().filter(|(_, a)| a.info.thread == sid).map(|(id, _)| *id).collect();
            for id in stale {
                st.approvals.remove(&id);
                self.emit(RunnerEvent::ApprovalDone(id));
            }
            if let Some(vm) = removed.and_then(|s| s.vm) {
                std::thread::spawn(move || vm.stop());
            }
            self.emit(RunnerEvent::Removed(sid));
        } else {
            self.emit(RunnerEvent::Thread(sid));
        }
        drop(st);
        self.bump();
    }

    pub fn input(&self, profile: Profile, pane: PaneId, ev: InputEvent) -> Result<()> {
        let pane = self.pane_checked(profile, pane)?;
        // Keys and pastes are new input; focus reports and the mouse wheel are not
        if matches!(ev, InputEvent::Key(_) | InputEvent::Paste(_)) {
            self.clear_done(pane.thread);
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
            self.emit(RunnerEvent::Thread(pane.thread));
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
    pub(super) fn with_term(&self, profile: Profile, pane: PaneId, f: impl FnOnce(&mut PaneTerm)) -> Result<()> {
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

    pub fn capture(&self, profile: Profile, sid: ThreadId) -> Result<Vec<String>> {
        let st = self.state();
        self.check_thread(&st, profile, sid)?;
        let s = &st.threads[&sid];
        let tab = s.tabs.get(s.active_tab).context("thread has no tab")?;
        let pane = st.panes.get(&tab.active_pane).context("no active pane")?;
        let p = pane.lock();
        let vt = p.term.vt();
        let blank = Cell::default();
        let lines = (0..vt.size().rows)
            .map(|r| {
                vt.line(r)
                    .iter()
                    .filter(|c| c.flags & flags::WIDE_SPACER == 0)
                    // An image has no text
                    .map(|c| if c.ch == roboport_proto::image::PLACEHOLDER { &blank } else { c })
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
}
