//! Guesses the agent state from title, progress, bell and notifications

use roboport_proto::AgentStatus;

#[derive(Debug, Default)]
pub struct StatusTracker {
    status: AgentStatus,
    progress_busy: bool,
    title_busy: bool,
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
        if self.status == AgentStatus::Exited || self.status.is_waiting() {
            return;
        }
        self.status = if self.progress_busy || self.title_busy { AgentStatus::Working } else { AgentStatus::Idle };
    }

    pub fn on_title(&mut self, title: &str) {
        let busy = title_says_busy(title);
        if busy && !self.title_busy && self.status.is_waiting() {
            // Work started again after the user answered
            self.status = AgentStatus::Working;
        }
        self.title_busy = busy;
        self.settle();
    }

    pub fn on_progress(&mut self, state: u8) {
        self.progress_busy = matches!(state, 1 | 3 | 4);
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
}
