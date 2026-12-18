//! Guesses the agent state from title, progress, bell and notifications

use roboport_proto::AgentStatus;

#[derive(Debug, Default)]
pub struct StatusTracker {
    status: AgentStatus,
    progress_busy: bool,
    title_busy: bool,
    /// The program reports its own state with OSC 7501, so title and progress no longer count
    program_status: bool,
}

/// Braille spinners and the spinner glyphs that agent CLIs put at the start of the title
fn title_says_busy(title: &str) -> bool {
    match title.trim_start().chars().next() {
        Some(c) => roboport_proto::is_busy_glyph(c),
        None => false,
    }
}

impl StatusTracker {
    pub fn status(&self) -> AgentStatus {
        self.status
    }

    fn settle(&mut self) {
        if self.program_status || self.status == AgentStatus::Exited || self.status.is_waiting() {
            return;
        }
        self.status = if self.progress_busy || self.title_busy { AgentStatus::Working } else { AgentStatus::Idle };
    }

    pub fn on_title(&mut self, title: &str) {
        let busy = title_says_busy(title);
        if self.program_status {
            self.title_busy = busy;
            return;
        }
        if busy && !self.title_busy && self.status.is_waiting() {
            // Work started again after the user answered
            self.status = AgentStatus::Working;
        }
        self.title_busy = busy;
        self.settle();
    }

    pub fn on_progress(&mut self, state: u8) {
        self.progress_busy = matches!(state, 1 | 3 | 4);
        if self.program_status {
            return;
        }
        if self.progress_busy && self.status.is_waiting() {
            self.status = AgentStatus::Working;
        }
        self.settle();
    }

    /// Bell or notification: the agent wants attention
    pub fn on_attention(&mut self) {
        // Keep the reason that a hook gave
        if self.status != AgentStatus::Exited && !self.status.is_waiting() {
            self.status = AgentStatus::Waiting;
        }
    }

    /// A harness hook says why the agent waits, or that the wait ended
    pub fn on_wait(&mut self, kind: &str) {
        if self.status == AgentStatus::Exited {
            return;
        }
        self.status = match kind {
            "question" => AgentStatus::Question,
            "plan" => AgentStatus::Plan,
            "permission" => AgentStatus::Permission,
            "clear" if self.status.is_waiting() => {
                self.status = AgentStatus::Idle;
                self.settle();
                return;
            }
            _ => return,
        };
    }

    /// An OSC 7501 report of the root record: `state` and the `kind` of a blocked state
    pub fn on_program_status(&mut self, state: &str, kind: Option<&str>) {
        if self.status == AgentStatus::Exited {
            return;
        }
        let status = match (state, kind) {
            ("working", _) => AgentStatus::Working,
            ("blocked", Some("permission")) => AgentStatus::Permission,
            ("blocked", Some("question")) => AgentStatus::Question,
            ("blocked" | "error", _) => AgentStatus::Waiting,
            ("done" | "idle", _) => AgentStatus::Idle,
            ("clear", _) => {
                self.program_status = false;
                if self.status.is_waiting() {
                    self.status = AgentStatus::Idle;
                }
                self.settle();
                return;
            }
            _ => return,
        };
        self.program_status = true;
        self.status = status;
    }

    /// The user typed into the pane
    pub fn on_input(&mut self) {
        if self.status.is_waiting() {
            self.status = AgentStatus::Idle;
            self.settle();
        }
    }

    pub fn on_exit(&mut self) {
        self.status = AgentStatus::Exited;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow() {
        let mut s = StatusTracker::default();
        s.on_title("✳ Claude Code");
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_title("⠂ Fixing tests");
        assert_eq!(s.status(), AgentStatus::Working);
        s.on_title("✳ Fixing tests");
        s.on_title("◑ Fixing tests");
        assert_eq!(s.status(), AgentStatus::Working);
        s.on_title("✳ Fixing tests");
        s.on_attention();
        assert_eq!(s.status(), AgentStatus::Waiting);
        s.on_input();
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_progress(3);
        assert_eq!(s.status(), AgentStatus::Working);
        s.on_progress(0);
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_wait("permission");
        s.on_attention();
        assert_eq!(s.status(), AgentStatus::Permission);
        s.on_wait("clear");
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_wait("plan");
        s.on_input();
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_exit();
        s.on_attention();
        s.on_wait("question");
        assert_eq!(s.status(), AgentStatus::Exited);
    }

    #[test]
    fn program_status_replaces_title_and_progress() {
        let mut s = StatusTracker::default();
        s.on_program_status("working", None);
        assert_eq!(s.status(), AgentStatus::Working);
        // The program said it works: a plain title or an end of progress does not change that
        s.on_title("π - roboport");
        s.on_progress(0);
        assert_eq!(s.status(), AgentStatus::Working);
        s.on_program_status("blocked", Some("question"));
        assert_eq!(s.status(), AgentStatus::Question);
        s.on_program_status("blocked", Some("permission"));
        assert_eq!(s.status(), AgentStatus::Permission);
        s.on_program_status("blocked", Some("auth"));
        assert_eq!(s.status(), AgentStatus::Waiting);
        s.on_input();
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_title("⠂ busy");
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_program_status("done", None);
        assert_eq!(s.status(), AgentStatus::Idle);
        s.on_program_status("error", None);
        assert_eq!(s.status(), AgentStatus::Waiting);
        s.on_program_status("nonsense", None);
        assert_eq!(s.status(), AgentStatus::Waiting);
        // After clear the title counts again
        s.on_program_status("clear", None);
        assert_eq!(s.status(), AgentStatus::Working);
        s.on_exit();
        s.on_program_status("working", None);
        assert_eq!(s.status(), AgentStatus::Exited);
    }
}
