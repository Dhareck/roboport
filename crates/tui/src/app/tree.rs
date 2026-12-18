//! Sidebar rows: the tree of projects and threads, folding and selection

use super::*;

impl App {
    // ---- sidebar ----

    /// A thread that rests goes into the "N more..." line: at once when it is done, else after a wait
    pub(super) fn quiet(&self, s: &ThreadInfo) -> bool {
        Some(s.id) != self.attached
            && matches!(s.status, AgentStatus::Idle | AgentStatus::Exited)
            && (s.done.is_some() || now().saturating_sub(s.last_activity) > self.config.ui.collapse_idle_after)
    }

    /// Text for the footer when the sidebar row of a thread is selected: why roboport would not archive it, or the recap of the agent
    pub fn selected_note(&self) -> Option<String> {
        if self.focus != Focus::Sidebar {
            return None;
        }
        let Some(Item::Thread(id)) = self.items().get(self.selected).cloned() else { return None };
        let s = self.threads.get(&id)?;
        if let Some(why) = &s.archive_hold {
            return Some(format!("not archived: {why}"));
        }
        s.done_recap.as_ref().filter(|_| s.done.is_some()).map(|r| format!("done: {r}"))
    }

    /// Marks the thread as done, or removes the mark of the user or of roboport.
    /// A mark of the agent is only a hint, so the key confirms it
    pub(super) fn toggle_done(&mut self, id: ThreadId) {
        let Some(s) = self.threads.get(&id) else { return };
        let remove = matches!(s.done, Some(DoneBy::User | DoneBy::Fetch));
        self.send(ClientMsg::MarkDone { thread: id, done: !remove, hint: false, recap: None });
        self.say(if remove { "done mark removed" } else { "marked done" });
    }

    /// Title and text of the notification for a new recap of an agent; None when there is nothing new
    pub fn done_notice(&self, id: ThreadId, old: Option<&ThreadInfo>) -> Option<(String, String)> {
        let s = self.any_thread(id)?;
        let new = s.done_recap.as_deref().filter(|_| s.done == Some(DoneBy::Agent))?;
        if old.and_then(|o| o.done_recap.as_deref()) == Some(new) {
            return None;
        }
        Some((format!("roboport: {}", s.name), new.to_owned()))
    }

    pub(super) fn notify_done(&mut self, id: ThreadId, old: Option<&ThreadInfo>) {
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

    /// The parent row of a thread in the sidebar. A thread whose parent is gone, or is in another
    /// project, is a root of its own project, so each project group holds all its threads
    fn tree_parent(&self, s: &ThreadInfo) -> Option<ThreadId> {
        s.parent.filter(|p| self.threads.get(p).is_some_and(|p| p.project_key() == s.project_key()))
    }

    /// Helper threads of a thread, by id, as the sidebar shows them
    pub(super) fn children(&self) -> BTreeMap<ThreadId, Vec<ThreadId>> {
        let mut map: BTreeMap<ThreadId, Vec<ThreadId>> = BTreeMap::new();
        for s in self.threads.values() {
            if let Some(p) = self.tree_parent(s) {
                map.entry(p).or_default().push(s.id);
            }
        }
        map
    }

    pub(super) fn is_root(&self, s: &ThreadInfo) -> bool {
        self.tree_parent(s).is_none()
    }

    /// Number of helper threads under a thread, at all depths
    pub fn descendants(&self, id: ThreadId) -> usize {
        roboport_proto::with_helpers(id, self.threads.values().map(|s| (s.id, s.parent))).len() - 1
    }

    /// Sidebar rows with the tree lines in front of each thread
    pub fn tree_items(&self) -> Vec<(Item, String)> {
        let kids = self.children();
        let mut groups: BTreeMap<String, Vec<&ThreadInfo>> = BTreeMap::new();
        for s in self.threads.values().filter(|s| self.is_root(s)) {
            groups.entry(s.project_key().to_owned()).or_default().push(s);
        }
        // The project view always shows its project row, as the header
        if let Some(p) = &self.scope {
            groups.entry(p.clone()).or_default();
        }
        let mut out = Vec::new();
        for (project, list) in groups {
            out.push((Item::Project(project.clone()), String::new()));
            if self.folded_projects.contains(&project) {
                // A folded project shows only the attached thread when it is in this project
                let shown = self.attached.filter(|a| self.threads.get(a).is_some_and(|s| s.project_key() == project));
                if let Some(a) = shown {
                    out.push((Item::Thread(a), "└ ".into()));
                }
                continue;
            }
            let expanded = self.expanded.contains(&project);
            // A tree is quiet only if every thread in the tree is quiet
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

    /// Rows a folded project hides: all its threads, minus the attached one when it shows
    pub fn hidden_in_project(&self, p: &str) -> usize {
        let in_project = |s: &ThreadInfo| s.project_key() == p;
        let n = self.threads.values().filter(|s| in_project(s)).count();
        let shown = self.attached.is_some_and(|a| self.threads.get(&a).is_some_and(in_project));
        n.saturating_sub(usize::from(shown))
    }

    pub(super) fn push_tree(
        &self,
        out: &mut Vec<(Item, String)>,
        id: ThreadId,
        lead: &str,
        last: bool,
        kids: &BTreeMap<ThreadId, Vec<ThreadId>>,
    ) {
        out.push((Item::Thread(id), format!("{lead}{}", if last { "└ " } else { "├ " })));
        if self.folded.contains(&id) {
            return;
        }
        let next = format!("{lead}{}", if last { "  " } else { "│ " });
        let list = kids.get(&id).map(Vec::as_slice).unwrap_or_default();
        for (i, &c) in list.iter().enumerate() {
            self.push_tree(out, c, &next, i + 1 == list.len(), kids);
        }
    }

    pub(super) fn tree_quiet(&self, id: ThreadId, kids: &BTreeMap<ThreadId, Vec<ThreadId>>) -> bool {
        self.threads.get(&id).is_some_and(|s| self.quiet(s))
            && kids.get(&id).into_iter().flatten().all(|&c| self.tree_quiet(c, kids))
    }

    /// Threads in sidebar order, including collapsed and folded ones
    pub(super) fn ordered_threads(&self) -> Vec<ThreadId> {
        let kids = self.children();
        let mut roots: Vec<&ThreadInfo> = self.threads.values().filter(|s| self.is_root(s)).collect();
        roots.sort_by(|a, b| a.project.cmp(&b.project).then(a.id.cmp(&b.id)));
        let mut out = Vec::new();
        let mut stack: Vec<ThreadId> = roots.iter().rev().map(|s| s.id).collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(kids.get(&id).into_iter().flatten().rev());
        }
        out
    }

    pub(super) fn toggle_fold(&mut self) {
        match self.items().get(self.selected).cloned() {
            Some(Item::Project(p)) => self.toggle_project(&p),
            Some(Item::Thread(id)) if self.descendants(id) > 0 && !self.folded.remove(&id) => {
                self.folded.insert(id);
            }
            _ => {}
        }
    }

    /// Fold or unfold a project; unfolding returns to the normal quiet view
    pub(super) fn toggle_project(&mut self, p: &str) {
        // The header of the project view does not fold
        if self.scope.is_some() {
            return;
        }
        if self.folded_projects.remove(p) {
            return;
        }
        self.folded_projects.insert(p.to_owned());
        self.expanded.remove(p);
    }

    pub(super) fn cycle_thread(&mut self, delta: isize) {
        let order = self.ordered_threads();
        if order.is_empty() {
            return;
        }
        let cur = self.attached.and_then(|a| order.iter().position(|&s| s == a)).unwrap_or(0) as isize;
        let next = order[((cur + delta).rem_euclid(order.len() as isize)) as usize];
        self.attach(next);
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let n = self.items().len() as isize;
        if n == 0 {
            return;
        }
        // A selection no longer in the tree starts from the first row
        let cur = (self.selected as isize).clamp(0, n - 1);
        self.selected = (cur + delta).clamp(0, n - 1) as usize;
    }

    pub(super) fn activate_item(&mut self, idx: usize) {
        match self.items().get(idx).cloned() {
            Some(Item::Thread(id)) => {
                self.selected = idx;
                self.attach(id);
                self.focus = Focus::Panes;
            }
            Some(Item::More { project, .. }) => {
                self.expanded.insert(project);
            }
            Some(Item::Project(p)) => {
                self.selected = idx;
                self.toggle_project(&p);
            }
            None => {}
        }
    }
}
