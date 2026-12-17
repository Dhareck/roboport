//! Review of a DevVM branch: clean text for clients, and the unfetched count

use std::time::Duration;

use roboport_devvm::repo::{self, RawReview};
use roboport_proto::Review;
use roboport_proto::text::clean_text;

/// Time between two queries of the count when nothing happened
pub const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// Shortest time between two queries after an agent turn or a fetch
pub const REFRESH_MIN: Duration = Duration::from_secs(5);
/// A query in the VM that takes longer gives "unknown"
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// A review with a diff can take longer
pub const REVIEW_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct ReviewState {
    /// None means unknown. Never 0 unless the runner checked it
    pub unfetched: Option<u32>,
    /// Files with changes that are not committed; None means unknown
    pub dirty: Option<u32>,
    pub checked: Option<std::time::Instant>,
    /// Something happened that can change the count (agent turn ended, fetch)
    pub stale: bool,
    pub in_flight: bool,
    /// The VM is gone, so no query can work
    pub vm_stopped: bool,
}

impl ReviewState {
    pub fn due(&self, has_repo: bool, ide_connected: bool) -> bool {
        needs_refresh(
            self.checked.map(|t| t.elapsed()),
            self.stale,
            self.in_flight,
            self.vm_stopped,
            has_repo,
            ide_connected,
        )
    }
}

/// Is a new query of the count due? `since` is the time since the last query
pub fn needs_refresh(
    since: Option<Duration>,
    stale: bool,
    in_flight: bool,
    vm_stopped: bool,
    has_repo: bool,
    ide_connected: bool,
) -> bool {
    if !has_repo || in_flight || vm_stopped || !ide_connected {
        return false;
    }
    match since {
        None => true,
        Some(t) if stale => t >= REFRESH_MIN,
        Some(t) => t >= REFRESH_EVERY,
    }
}

/// What the VM says about the work of the session branch, from a fresh query
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchState {
    /// Commits that the host repo does not have
    pub unfetched: u32,
    /// Files with changes that are not committed
    pub dirty: u32,
}

impl BranchState {
    /// Nothing is lost if the session ends now
    pub fn clean(self) -> bool {
        self.unfetched == 0 && self.dirty == 0
    }
}

/// A fetch that took everything marks the session as done, but only when the agent does not work.
/// `branch` is None when the query failed: unknown is never clean
pub fn fetch_marks_done(branch: Option<BranchState>, status: roboport_proto::AgentStatus) -> bool {
    branch.is_some_and(BranchState::clean) && status == roboport_proto::AgentStatus::Idle
}

fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

/// Turns the bytes of the VM into a message. All text is cleaned here, once, before any client gets it
pub fn build_review(branch: &str, base: &str, host_tip: Option<&str>, raw: &RawReview) -> Review {
    let stat = clean_text(&raw.stat);
    let diff = clean_text(&raw.diff);
    Review {
        branch: branch.to_owned(),
        base: short(base),
        tip: short(&raw.meta.tip),
        commits: raw.meta.commits,
        unfetched: Some(repo::unfetched(&raw.meta, host_tip)),
        dirty: raw.meta.dirty,
        stat: stat.text,
        diff: diff.text,
        truncated: raw.truncated,
        removed: stat.removed + diff.removed,
        rewritten: !raw.meta.ancestor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roboport_devvm::repo::Meta;

    #[test]
    fn hostile_text_is_clean_in_the_message() {
        let raw = RawReview {
            meta: Meta { tip: "abcdef0123456789".into(), commits: 2, ancestor: true, ..Default::default() },
            stat: b" evil\x1b]0;pwned\x07 | 1 +\n".to_vec(),
            diff: b"+x\x1b]52;c;AAAA\x07\x1b[2J\n+\xe2\x80\xaeevil\n+\xc2\x9b31m\n".to_vec(),
            truncated: false,
        };
        let r = build_review("roboport/x-1-abcd", "0123456789abcdef", None, &raw);
        for t in [&r.stat, &r.diff] {
            assert!(t.chars().all(|c| c == '\n' || c == '\t' || !c.is_control()), "{t:?}");
        }
        assert!(!r.diff.contains("52;c") && !r.stat.contains("pwned"));
        assert_eq!(r.diff, "+x\n+evil\n+\n");
        assert!(r.removed > 0);
        assert_eq!(
            (r.base.as_str(), r.tip.as_str(), r.unfetched, r.rewritten),
            ("0123456789", "abcdef0123", Some(2), false)
        );
    }

    #[test]
    fn a_fetch_marks_done_only_for_a_clean_branch_and_an_idle_agent() {
        use roboport_proto::AgentStatus::*;
        let b = |unfetched, dirty| Some(BranchState { unfetched, dirty });
        assert!(fetch_marks_done(b(0, 0), Idle));
        assert!(!fetch_marks_done(None, Idle), "unknown is not clean");
        assert!(!fetch_marks_done(b(1, 0), Idle), "the agent made a new commit");
        assert!(!fetch_marks_done(b(0, 2), Idle), "files that are not committed");
        assert!(!fetch_marks_done(b(0, 0), Working));
        assert!(!fetch_marks_done(b(0, 0), Question));
    }

    #[test]
    fn refresh_rules() {
        let s = Duration::from_secs;
        // never when it cannot work or nobody looks
        assert!(!needs_refresh(None, false, false, true, true, true));
        assert!(!needs_refresh(None, false, false, false, false, true));
        assert!(!needs_refresh(None, false, false, false, true, false));
        assert!(!needs_refresh(None, false, true, false, true, true));
        // first check at once
        assert!(needs_refresh(None, false, false, false, true, true));
        // slow poll
        assert!(!needs_refresh(Some(s(59)), false, false, false, true, true));
        assert!(needs_refresh(Some(s(60)), false, false, false, true, true));
        // after an agent turn, soon but not at once
        assert!(!needs_refresh(Some(s(2)), true, false, false, true, true));
        assert!(needs_refresh(Some(s(5)), true, false, false, true, true));
    }
}
