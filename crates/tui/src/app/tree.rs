//! Sidebar rows: the tree of projects and sessions, folding and selection

use super::*;

impl App {
    // ---- sidebar ----

    /// A session that rests goes into the "N more..." line: at once when it is done, else after a wait
    pub(super) fn quiet(&self, s: &SessionInfo) -> bool {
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
    pub(super) fn toggle_done(&mut self, id: SessionId) {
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

    pub(super) fn notify_done(&mut self, id: SessionId, old: Option<&SessionInfo>) {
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
    pub(super) fn children(&self) -> BTreeMap<SessionId, Vec<SessionId>> {
        let mut map: BTreeMap<SessionId, Vec<SessionId>> = BTreeMap::new();
        for s in self.sessions.values() {
            if let Some(p) = s.parent.filter(|p| self.sessions.contains_key(p)) {
                map.entry(p).or_default().push(s.id);
            }
        }
        map
    }

    pub(super) fn is_root(&self, s: &SessionInfo) -> bool {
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

    pub(super) fn push_tree(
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

    pub(super) fn tree_quiet(&self, id: SessionId, kids: &BTreeMap<SessionId, Vec<SessionId>>) -> bool {
        self.sessions.get(&id).is_some_and(|s| self.quiet(s))
            && kids.get(&id).into_iter().flatten().all(|&c| self.tree_quiet(c, kids))
    }

    /// Sessions in sidebar order, including collapsed and folded ones
    pub(super) fn ordered_sessions(&self) -> Vec<SessionId> {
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

    pub(super) fn toggle_fold(&mut self) {
        if let Some(Item::Session(id)) = self.items().get(self.selected).cloned()
            && self.descendants(id) > 0
            && !self.folded.remove(&id)
        {
            self.folded.insert(id);
        }
    }

    pub(super) fn cycle_session(&mut self, delta: isize) {
        let order = self.ordered_sessions();
        if order.is_empty() {
            return;
        }
        let cur = self.attached.and_then(|a| order.iter().position(|&s| s == a)).unwrap_or(0) as isize;
        let next = order[((cur + delta).rem_euclid(order.len() as isize)) as usize];
        self.attach(next);
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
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

    pub(super) fn activate_item(&mut self, idx: usize) {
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
}
