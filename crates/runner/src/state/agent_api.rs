//! Requests from `roboport-agent` in a VM, and the approvals

use super::*;

impl Runner {
    // ---- agent API ----

    /// A request from `roboport-agent` in the VM of session `sid`
    pub(super) fn agent_request(self: &Arc<Self>, sid: SessionId, guest_id: u64, data: &[u8]) {
        let Some(vm) = self.state().sessions.get(&sid).and_then(|s| s.vm.clone()) else { return };
        if let Some(reply) = self.agent_dispatch(sid, guest_id, &vm, data) {
            vm.agent_reply(guest_id, to_payload(&reply));
        }
    }

    /// None when the answer waits for the user
    pub(super) fn agent_dispatch(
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

    pub(super) fn agent_create(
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

    pub(super) fn create_child(self: &Arc<Self>, parent: SessionId, plan: ChildPlan) -> AgentReply {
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

    pub(super) fn answer(self: &Arc<Self>, id: u64, allow: bool, why: &str) {
        let Some(a) = self.state().approvals.remove(&id) else { return };
        self.emit(RunnerEvent::ApprovalDone(id));
        tracing::info!(session = a.info.session, "approval {id}: {}", if allow { "approved" } else { why });
        let reply = if allow { self.create_child(a.info.session, a.plan) } else { AgentReply::Denied(why.into()) };
        a.vm.agent_reply(a.guest_id, to_payload(&reply));
    }
}
