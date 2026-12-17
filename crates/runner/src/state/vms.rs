//! DevVMs: start, fetch, review, and the events of a VM

use super::*;

impl Runner {
    // ---- DevVMs ----

    /// Removes VMs of an earlier runner that crashed. Blocks
    pub fn cleanup_stale_vms(&self) {
        vm::cleanup_stale(&self.vm_label, &vms_dir());
    }

    pub(super) fn start_vm(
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
    pub(super) fn vm_stopped(&self, sid: SessionId) {
        if let Some(s) = self.state().sessions.get_mut(&sid) {
            s.review.vm_stopped = true;
            s.review.unfetched = None;
            s.review.dirty = None;
        }
        self.emit(RunnerEvent::Session(sid));
    }

    pub(super) fn set_stale(&self, sid: SessionId) {
        if let Some(s) = self.state().sessions.get_mut(&sid) {
            s.review.stale = true;
            s.review.checked = None;
        }
    }

    /// The VM of a session with a repo
    pub(super) fn repo_vm(&self, profile: Profile, sid: SessionId) -> Result<Arc<VmHandle>> {
        let st = self.state();
        self.check_session(&st, profile, sid)?;
        let vm = st.sessions[&sid].vm.clone().context("not a DevVM session")?;
        if vm.repo.is_none() {
            bail!("this session has no repo");
        }
        Ok(vm)
    }

    /// Stores the result of a query. The count is unknown after an error
    pub(super) fn store_unfetched(&self, sid: SessionId, count: Option<u32>, dirty: Option<u32>) {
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
    pub(super) fn claim_review(&self, sid: SessionId) -> bool {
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
    pub(super) async fn refresh_one(&self, sid: SessionId) -> Result<Option<BranchState>> {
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
}

/// Dim status line written into the panes of a starting VM
pub(super) fn vm_note(text: &str) -> Vec<u8> {
    format!("\x1b[2mroboport: {}\x1b[0m\r\n", roboport_term::sanitize(text)).into_bytes()
}

pub(super) async fn route_vm_events(
    runner: std::sync::Weak<Runner>,
    sid: SessionId,
    mut rx: mpsc::UnboundedReceiver<VmEvent>,
) {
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
