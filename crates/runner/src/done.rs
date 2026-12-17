//! The done mark of a session: who may set it, and when it ends

use roboport_proto::{DoneBy, MAX_RECAP};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneMark {
    pub by: DoneBy,
    /// Unix seconds when the mark was set; the archive timer starts here
    pub at: u64,
    pub recap: Option<String>,
}

/// What a new mark does to the old one
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marked {
    /// The old mark stays: a hint never replaces a mark of the user or of roboport
    Ignored,
    /// The mark is new, or the weaker mark became a stronger one: the time starts again
    Set(DoneMark),
    /// An agent repeats its hint: the time stays
    Updated(DoneMark),
}

/// The recap without control characters, cut at `MAX_RECAP`; None when it is empty.
/// A VM can send any text, so this runs in the runner
pub fn clean_recap(text: Option<&str>) -> Option<String> {
    let t: String = text?.chars().filter(|c| !roboport_proto::text::is_unsafe_inline(*c)).take(MAX_RECAP).collect();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

pub fn mark(old: Option<&DoneMark>, by: DoneBy, recap: Option<String>, now: u64) -> Marked {
    match old {
        Some(o) if o.by.confirmed() && !by.confirmed() => Marked::Ignored,
        Some(o) if !o.by.confirmed() && !by.confirmed() => {
            Marked::Updated(DoneMark { by, at: o.at, recap: recap.or_else(|| o.recap.clone()) })
        }
        _ => Marked::Set(DoneMark { by, at: now, recap }),
    }
}

/// May this request remove the mark? A hint cannot remove a mark of the user
pub fn may_remove(old: &DoneMark, hint: bool) -> bool {
    !hint || !old.by.confirmed()
}

/// A notification with the recap shows when the agent gives a new text
pub fn should_notify(old: Option<&str>, new: Option<&str>) -> bool {
    new.is_some() && old != new
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(by: DoneBy, at: u64) -> DoneMark {
        DoneMark { by, at, recap: None }
    }

    #[test]
    fn a_hint_never_replaces_a_stronger_mark() {
        assert_eq!(mark(Some(&m(DoneBy::User, 1)), DoneBy::Agent, None, 9), Marked::Ignored);
        assert_eq!(mark(Some(&m(DoneBy::Fetch, 1)), DoneBy::Agent, None, 9), Marked::Ignored);
    }

    #[test]
    fn the_user_confirms_a_hint_and_the_time_starts_again() {
        assert_eq!(mark(Some(&m(DoneBy::Agent, 1)), DoneBy::User, None, 9), Marked::Set(m(DoneBy::User, 9)));
        assert_eq!(mark(None, DoneBy::Fetch, None, 5), Marked::Set(m(DoneBy::Fetch, 5)));
    }

    #[test]
    fn a_repeated_hint_keeps_the_time_and_the_old_recap() {
        let old = DoneMark { by: DoneBy::Agent, at: 1, recap: Some("a".into()) };
        let Marked::Updated(n) = mark(Some(&old), DoneBy::Agent, None, 9) else { panic!() };
        assert_eq!((n.at, n.recap.as_deref()), (1, Some("a")));
        let Marked::Updated(n) = mark(Some(&old), DoneBy::Agent, Some("b".into()), 9) else { panic!() };
        assert_eq!(n.recap.as_deref(), Some("b"));
    }

    #[test]
    fn a_hint_cannot_remove_a_user_mark() {
        assert!(!may_remove(&m(DoneBy::User, 1), true));
        assert!(may_remove(&m(DoneBy::User, 1), false));
        assert!(may_remove(&m(DoneBy::Agent, 1), true));
    }

    #[test]
    fn recap_is_clean_and_short() {
        assert_eq!(clean_recap(Some("  ok\x1b[2J\n done ")).as_deref(), Some("ok[2J done"));
        assert_eq!(clean_recap(Some("a\u{202e}b\u{200b}c")).as_deref(), Some("abc"));
        assert_eq!(clean_recap(Some(" \n ")), None);
        assert_eq!(clean_recap(None), None);
        assert_eq!(clean_recap(Some(&"x".repeat(500))).unwrap().len(), MAX_RECAP);
    }

    #[test]
    fn notify_only_for_a_new_recap() {
        assert!(should_notify(None, Some("a")));
        assert!(should_notify(Some("a"), Some("b")));
        assert!(!should_notify(Some("a"), Some("a")));
        assert!(!should_notify(None, None));
    }
}
