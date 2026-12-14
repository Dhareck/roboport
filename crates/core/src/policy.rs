//! Who may do what. Access to roboport is shell access, so checks are strict

use roboport_proto::{Isolation, Profile};

pub fn may_create(profile: Profile, isolation: Isolation) -> Result<(), String> {
    match (profile, isolation) {
        (Profile::Owner, _) => Ok(()),
        (Profile::Remote, Isolation::DevVm) => Ok(()),
        (Profile::Remote, Isolation::Naked) => {
            Err("remote clients may not create naked sessions".into())
        }
    }
}

/// Remote clients may only touch sessions with at least DevVm isolation
pub fn may_access(profile: Profile, isolation: Isolation) -> bool {
    profile == Profile::Owner || isolation == Isolation::DevVm
}

/// A connection can lower its profile but never raise it
pub fn lower(current: Profile, requested: Profile) -> Profile {
    current.min(requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_cannot_go_naked() {
        assert!(may_create(Profile::Remote, Isolation::Naked).is_err());
        assert!(may_create(Profile::Remote, Isolation::DevVm).is_ok());
        assert!(may_create(Profile::Owner, Isolation::Naked).is_ok());
        assert!(!may_access(Profile::Remote, Isolation::Naked));
    }

    #[test]
    fn profile_only_goes_down() {
        assert_eq!(lower(Profile::Remote, Profile::Owner), Profile::Remote);
        assert_eq!(lower(Profile::Owner, Profile::Remote), Profile::Remote);
    }
}
