//! Saved threads, the archive and its timer

use super::*;

impl Runner {
    // ---- saved threads ----

    /// The conversation id that a hook reported, from the first pane that has one.
    /// A DevVM thread has no use for it: its disk is gone after a stop
    pub(super) fn conversation_id(&self, st: &State, s: &Thread) -> Option<String> {
        if s.isolation == Isolation::DevVm {
            return None;
        }
        s.tabs
            .iter()
            .flat_map(|t| layout::panes(&t.layout))
            .find_map(|id| st.panes.get(&id).and_then(|p| p.lock().term.claude_session().map(str::to_owned)))
    }

    pub(super) fn snapshot(&self) -> Vec<SavedThread> {
        let st = self.state();
        st.threads
            .values()
            .filter(|s| !s.helper && (s.restartable || s.isolation == Isolation::DevVm))
            .map(|s| self.saved_of(&st, s))
            .collect()
    }

    pub(super) fn saved_of(&self, st: &State, s: &Thread) -> SavedThread {
        SavedThread {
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

    /// Writes the thread list if it changed; the daemon calls this every second
    pub fn save_if_changed(&self) {
        self.saved.save_live(|| self.snapshot());
    }

    /// The offer has names and folders of naked threads, so only the owner can read it
    pub fn saved_list(&self, profile: Profile) -> Result<Vec<SavedInfo>> {
        if profile != Profile::Owner {
            bail!("only the owner can list saved threads");
        }
        Ok(self.saved.list(&self.config))
    }

    /// Starts saved threads again; `ids` empty means all that can restart
    pub fn restore_saved(self: &Arc<Self>, profile: Profile, ids: &[u64]) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can restore threads");
        }
        let failed = self.saved.restore(ids, |s| self.restore_one(s).map(|_| ()), || self.snapshot());
        if !failed.is_empty() {
            bail!("cannot restore {}", failed.join("; "));
        }
        Ok(())
    }

    /// The harness has `resume_args`, so one conversation can start again
    pub(super) fn can_resume_id(&self, harness: &str) -> bool {
        self.config.harness.get(harness).is_some_and(|h| !h.resume_args.is_empty())
    }

    pub(super) fn restore_one(self: &Arc<Self>, s: &SavedThread) -> Result<ThreadId> {
        let command = match (&s.harness, &s.claude_session) {
            (Some(name), Some(id)) if self.can_resume_id(name) => {
                CommandSpec::ResumeId { name: name.clone(), id: id.clone() }
            }
            (Some(name), _) => CommandSpec::Resume { name: name.clone() },
            (None, _) => CommandSpec::Shell,
        };
        let sid = self.create_thread(
            Profile::Owner,
            CreateThread {
                name: s.named.then(|| s.name.clone()),
                cwd: Some(s.cwd.clone()),
                command,
                isolation: Isolation::Naked,
                size: Size::new(80, 24),
                // Saved threads keep no parent: the ids of a later runner are new
                parent: None,
            },
        )?;
        for _ in s.tabs.iter().skip(1) {
            self.new_tab(Profile::Owner, sid, None)?;
        }
        let mut st = self.state();
        let thread = st.threads.get_mut(&sid).context("thread is gone")?;
        for (tab, name) in thread.tabs.iter_mut().zip(&s.tabs) {
            tab.name = name.clone();
        }
        thread.active_tab = 0;
        drop(st);
        self.emit(RunnerEvent::Thread(sid));
        Ok(sid)
    }

    // ---- archive ----

    /// The records hold names and folders of naked threads, so only the owner can use them
    pub(super) fn owner_only(profile: Profile, what: &str) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can {what} archived threads");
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

    /// Starts the thread of a record again. A DevVM record cannot start: its disk is gone
    pub fn archive_restore(self: &Arc<Self>, profile: Profile, id: u64) -> Result<ThreadId> {
        Self::owner_only(profile, "restore")?;
        self.saved.restore_archive(
            id,
            |rec| {
                if rec.thread.devvm {
                    match &rec.thread.branch {
                        Some(b) => {
                            bail!("lost (DevVM): the VM disk is deleted; the branch {b} in your repo has the commits")
                        }
                        None => bail!("lost (DevVM): the VM disk is deleted and the thread had no branch"),
                    }
                }
                self.restore_one(&rec.thread)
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

    /// The user asks to archive a thread now. Rules that protect work still apply: no helpers,
    /// and a DevVM thread needs a repo and a clean, fetched branch
    pub async fn archive_by_user(self: &Arc<Self>, profile: Profile, sid: ThreadId) -> Result<u64> {
        if profile != Profile::Owner {
            bail!("only the owner can archive threads");
        }
        let f = {
            let mut st = self.state();
            let s = st.threads.get(&sid).context("no such thread")?;
            if s.archiving {
                bail!("the thread is being archived already");
            }
            let f = self.facts(&st, s, false);
            if f.is_helper {
                bail!("a helper thread cannot be archived; kill it, or archive its parent when the helpers are gone");
            }
            if f.helpers > 0 {
                bail!("the thread has helper threads; kill them first");
            }
            if f.devvm && !f.has_repo {
                bail!("no repo, the files in the VM would be lost");
            }
            st.threads.get_mut(&sid).unwrap().archiving = true;
            f
        };
        let res = async {
            if f.devvm {
                let res = self.check_branch(Profile::Owner, sid).await;
                let (u, d) = (res.as_ref().ok().map(|b| b.unfetched), res.as_ref().ok().map(|b| b.dirty));
                // The warning in the sidebar comes from these numbers
                self.store_unfetched(sid, u, d);
                archive::judge(res.ok()).map_err(anyhow::Error::msg)?;
            }
            let r = Arc::clone(self);
            tokio::task::spawn_blocking(move || r.archive_now(sid)).await?
        }
        .await;
        // When the archive works the thread is gone, so this does nothing
        if let Some(s) = self.state().threads.get_mut(&sid) {
            s.archiving = false;
        }
        res
    }

    /// Keeps a record of the thread, then stops it. This does not check any rule: the caller must
    /// have checked that the thread is done and that nothing is lost. A failed write stops nothing
    pub(crate) fn archive_now(&self, sid: ThreadId) -> Result<u64> {
        let (saved, recap) = {
            let st = self.state();
            let s = st.threads.get(&sid).context("no such thread")?;
            (self.saved_of(&st, s), s.done.as_ref().and_then(|d| d.recap.clone()))
        };
        let screen = saved::trim_screen(self.capture(Profile::Owner, sid).unwrap_or_default());
        let id = self.saved.add_archive(saved, recap, screen, now()).context("cannot write the archive record")?;
        if let Err(e) = self.kill_thread(Profile::Owner, sid, false) {
            self.saved.remove_archive(id);
            return Err(e);
        }
        Ok(id)
    }

    // ---- archive timer ----

    /// What the archive rules need to know about a thread. `attached` is read only when asked
    pub(super) fn facts(&self, st: &State, s: &Thread, with_attached: bool) -> Facts {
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
            // Children of the tree are free threads; a helper whose parent is gone is free too
            helpers: st.threads.values().filter(|c| c.helper && c.parent == Some(s.id)).count(),
            is_helper: s.helper && s.parent.is_some_and(|p| st.threads.contains_key(&p)),
            devvm: s.isolation == Isolation::DevVm,
            has_repo: s.vm.as_ref().is_some_and(|v| v.repo.is_some()),
        }
    }

    pub(super) fn step_now(&self, sid: ThreadId) -> Step {
        let st = self.state();
        match st.threads.get(&sid) {
            Some(s) => archive::decide(&self.facts(&st, s, true), now(), self.config.runner.archive_after),
            None => Step::Wait,
        }
    }

    /// The daemon calls this every second. It starts at most one archive job, and a thread that was not
    /// safe is asked again after a minute only
    pub fn archive_tick(self: &Arc<Self>) {
        let after = self.config.runner.archive_after;
        if after == 0 {
            return;
        }
        let due = {
            let mut st = self.state();
            let t = Instant::now();
            let found = st.threads.values().find_map(|s| {
                if s.archiving || s.archive_next.is_some_and(|n| n > t) {
                    return None;
                }
                match archive::decide(&self.facts(&st, s, true), now(), after) {
                    Step::Wait => None,
                    step => Some((s.id, step)),
                }
            });
            if let Some((sid, _)) = found {
                st.threads.get_mut(&sid).unwrap().archiving = true;
            }
            found
        };
        if let Some((sid, step)) = due {
            let r = Arc::clone(self);
            tokio::spawn(async move {
                let res = r.archive_job(sid, step).await;
                if let Err(e) = &res {
                    tracing::info!(thread = sid, "not archived: {e}");
                }
                if let Some(s) = r.state().threads.get_mut(&sid) {
                    s.archiving = false;
                    s.archive_next = res.is_err().then(|| Instant::now() + archive::RETRY_AFTER);
                }
            });
        }
    }

    pub(super) async fn archive_job(self: &Arc<Self>, sid: ThreadId, step: Step) -> Result<()> {
        if step == Step::CheckBranch {
            let res = self.check_branch(Profile::Owner, sid).await;
            let (u, d) = (res.as_ref().ok().map(|b| b.unfetched), res.as_ref().ok().map(|b| b.dirty));
            // The warning in the sidebar comes from these numbers
            self.store_unfetched(sid, u, d);
            archive::judge(res.ok()).map_err(anyhow::Error::msg)?;
        }
        // Nothing may have changed while the VM answered
        if self.step_now(sid) == Step::Wait {
            bail!("the thread changed");
        }
        let r = Arc::clone(self);
        let id = tokio::task::spawn_blocking(move || r.archive_now(sid)).await??;
        tracing::info!(thread = sid, record = id, "archived a done thread");
        Ok(())
    }

    pub fn dismiss_saved(&self, profile: Profile) -> Result<()> {
        if profile != Profile::Owner {
            bail!("only the owner can dismiss saved threads");
        }
        self.saved.dismiss();
        Ok(())
    }
}
