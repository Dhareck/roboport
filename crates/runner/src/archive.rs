//! When a done session may be archived, and why it is not archived

use roboport_proto::AgentStatus;

use crate::review::BranchState;

/// How often the runner asks a VM again after it found work that is not safe
pub const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// What the runner knows about one session
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// Unix seconds of a done mark that the user or roboport made. A hint of the agent is None here:
    /// it never leads to a stop
    pub confirmed_done_at: Option<u64>,
    /// A client shows the session now
    pub attached: bool,
    pub status: AgentStatus,
    /// Sessions that this session started
    pub helpers: usize,
    /// An agent started this session
    pub is_helper: bool,
    pub devvm: bool,
    pub has_repo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Wait,
    /// A DevVM session: ask the VM first, and archive only if nothing is lost
    CheckBranch,
    Archive,
}

/// The next step for a session. `after` is `archive_after`; 0 means never
pub fn decide(f: &Facts, now: u64, after: u64) -> Step {
    let Some(at) = f.confirmed_done_at else { return Step::Wait };
    if after == 0 || now.saturating_sub(at) < after {
        return Step::Wait;
    }
    let resting = matches!(f.status, AgentStatus::Idle | AgentStatus::Exited);
    // A session that is shown, busy or waiting stays. A helper would be cut from its parent, and a parent
    // would leave its helpers with no parent
    if f.attached || !resting || f.is_helper || f.helpers > 0 {
        return Step::Wait;
    }
    match (f.devvm, f.has_repo) {
        (false, _) => Step::Archive,
        // The files are only in the VM, and there is no branch to fetch
        (true, false) => Step::Wait,
        (true, true) => Step::CheckBranch,
    }
}

/// The answer of a fresh query of the VM. Unknown is not safe
pub fn judge(branch: Option<BranchState>) -> Result<(), String> {
    match branch {
        None => Err("cannot read the VM".into()),
        Some(b) => blocked(b.unfetched, b.dirty).map_or(Ok(()), Err),
    }
}

fn blocked(unfetched: u32, dirty: u32) -> Option<String> {
    let noun = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (unfetched, dirty) {
        (0, 0) => None,
        (u, 0) => Some(format!("{} not fetched", noun(u, "commit", "commits"))),
        (0, d) => Some(format!("{} not committed", noun(d, "file", "files"))),
        (u, d) => {
            Some(format!("{} not fetched, {} not committed", noun(u, "commit", "commits"), noun(d, "file", "files")))
        }
    }
}

/// The reason for the sidebar warning, from the numbers that the runner already has. None when the
/// session is not at risk, or when an agent hint is the only mark (a hint never archives)
pub fn cached_hold(f: &Facts, unfetched: Option<u32>, dirty: Option<u32>, vm_stopped: bool) -> Option<String> {
    f.confirmed_done_at?;
    if f.helpers > 0 {
        return Some("has helper sessions".into());
    }
    if !f.devvm {
        return None;
    }
    if !f.has_repo {
        return Some("no repo, the files in the VM would be lost".into());
    }
    match (unfetched, dirty) {
        _ if vm_stopped => Some("cannot read the VM".into()),
        (Some(u), Some(d)) => blocked(u, d),
        _ => Some("cannot read the VM".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn facts() -> Facts {
        Facts {
            confirmed_done_at: Some(1_000),
            attached: false,
            status: AgentStatus::Idle,
            helpers: 0,
            is_helper: false,
            devvm: false,
            has_repo: false,
        }
    }

    fn step(f: Facts) -> Step {
        decide(&f, 1_000 + DAY, DAY)
    }

    #[test]
    fn a_naked_session_that_rests_is_archived_after_the_time() {
        assert_eq!(decide(&facts(), 1_000 + DAY - 1, DAY), Step::Wait);
        assert_eq!(step(facts()), Step::Archive);
        assert_eq!(step(Facts { status: AgentStatus::Exited, ..facts() }), Step::Archive);
    }

    #[test]
    fn nothing_is_archived_without_a_confirmed_mark_or_with_the_timer_off() {
        // A hint of the agent has no time here
        assert_eq!(step(Facts { confirmed_done_at: None, ..facts() }), Step::Wait);
        assert_eq!(decide(&facts(), u64::MAX, 0), Step::Wait);
    }

    #[test]
    fn a_session_that_is_shown_busy_or_waiting_stays() {
        assert_eq!(step(Facts { attached: true, ..facts() }), Step::Wait);
        for s in [
            AgentStatus::Working,
            AgentStatus::Waiting,
            AgentStatus::Question,
            AgentStatus::Plan,
            AgentStatus::Permission,
        ] {
            assert_eq!(step(Facts { status: s, ..facts() }), Step::Wait, "{s:?}");
        }
    }

    #[test]
    fn helpers_and_parents_stay() {
        assert_eq!(step(Facts { is_helper: true, ..facts() }), Step::Wait);
        assert_eq!(step(Facts { helpers: 1, ..facts() }), Step::Wait);
    }

    #[test]
    fn a_devvm_session_needs_a_repo_and_a_clean_check() {
        assert_eq!(step(Facts { devvm: true, has_repo: true, ..facts() }), Step::CheckBranch);
        assert_eq!(step(Facts { devvm: true, has_repo: false, ..facts() }), Step::Wait);
    }

    #[test]
    fn only_a_fresh_clean_answer_is_safe() {
        let b = |unfetched, dirty| Some(BranchState { unfetched, dirty });
        assert_eq!(judge(b(0, 0)), Ok(()));
        assert_eq!(judge(b(3, 0)), Err("3 commits not fetched".into()));
        assert_eq!(judge(b(1, 0)), Err("1 commit not fetched".into()));
        assert_eq!(judge(b(0, 2)), Err("2 files not committed".into()));
        assert_eq!(judge(b(1, 1)), Err("1 commit not fetched, 1 file not committed".into()));
        assert_eq!(judge(None), Err("cannot read the VM".into()));
    }

    #[test]
    fn the_warning_follows_the_cached_numbers() {
        let vm = Facts { devvm: true, has_repo: true, ..facts() };
        assert_eq!(cached_hold(&vm, Some(0), Some(0), false), None);
        assert_eq!(cached_hold(&vm, Some(2), Some(0), false).as_deref(), Some("2 commits not fetched"));
        assert_eq!(cached_hold(&vm, Some(0), Some(1), false).as_deref(), Some("1 file not committed"));
        // Unknown is a warning, never 0
        assert_eq!(cached_hold(&vm, None, None, false).as_deref(), Some("cannot read the VM"));
        assert_eq!(cached_hold(&vm, Some(0), Some(0), true).as_deref(), Some("cannot read the VM"));
        let no_repo = Facts { has_repo: false, ..vm };
        assert!(cached_hold(&no_repo, None, None, false).unwrap().starts_with("no repo"));
        // A naked session has nothing to lose, a hint of the agent has no warning, helpers do
        assert_eq!(cached_hold(&facts(), None, None, false), None);
        assert_eq!(cached_hold(&Facts { confirmed_done_at: None, ..vm }, Some(5), Some(5), false), None);
        assert_eq!(
            cached_hold(&Facts { helpers: 2, ..facts() }, None, None, false).as_deref(),
            Some("has helper sessions")
        );
    }
}
