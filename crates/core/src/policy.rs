//! Who may do what. Access to roboport is shell access, so checks are strict

use std::collections::BTreeMap;

use roboport_proto::{Isolation, Profile};

use crate::config::{DevVm, Network};

pub fn may_create(profile: Profile, isolation: Isolation) -> Result<(), String> {
    match (profile, isolation) {
        (Profile::Owner, _) => Ok(()),
        (Profile::Remote, Isolation::DevVm) => Ok(()),
        (Profile::Remote, Isolation::Naked) => Err("remote clients may not create naked sessions".into()),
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

/// An agent in a VM can never start a naked session, also not with an approval
pub fn agent_may_create(isolation: Isolation) -> Result<(), String> {
    match isolation {
        Isolation::DevVm => Ok(()),
        Isolation::Naked => Err("an agent in a DevVM cannot start a naked session".into()),
    }
}

// ---- network presets ----

pub const PRESET_AGENT: &[&str] = &["api.anthropic.com", "claude.ai"];
pub const PRESET_GITHUB: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
];
pub const PRESET_REGISTRIES: &[&str] = &[
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "crates.io",
    "index.crates.io",
    "static.crates.io",
    "proxy.golang.org",
    "sum.golang.org",
    "dl-cdn.alpinelinux.org",
];
pub const PRESETS: &[&str] = &["agent", "github", "registries", "full", "none"];

/// Domains of a preset; None for an unknown name. "full" has no list, see `Network::is_full`
pub fn preset_domains(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "agent" => PRESET_AGENT,
        "github" => PRESET_GITHUB,
        "registries" => PRESET_REGISTRIES,
        "full" | "none" => &[],
        _ => return None,
    })
}

/// A domain or `*.domain`, lower case, at least 2 labels
pub fn valid_domain_pattern(d: &str) -> bool {
    let h = d.strip_prefix("*.").unwrap_or(d);
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        // No IP address: the top label has a letter
        && h.rsplit('.').next().is_some_and(|t| t.bytes().any(|b| b.is_ascii_lowercase()))
}

fn norm(d: &str) -> String {
    d.trim().trim_end_matches('.').to_ascii_lowercase()
}

impl Network {
    pub fn is_full(&self) -> bool {
        self.presets.iter().any(|p| p == "full")
    }

    /// All domain patterns, presets expanded
    pub fn patterns(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .presets
            .iter()
            .filter_map(|p| preset_domains(p))
            .flatten()
            .map(|d| d.to_string())
            .chain(self.allow.iter().map(|d| norm(d)))
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

/// Parent pattern allows all hosts that the child pattern allows
fn covers(parent: &str, child: &str) -> bool {
    let (p_wild, p) = match parent.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, parent),
    };
    let (c_wild, c) = match child.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, child),
    };
    let below = c.len() > p.len() && c.ends_with(p) && c.as_bytes()[c.len() - p.len() - 1] == b'.';
    match (p_wild, c_wild) {
        (false, false) => p == c,
        (false, true) => false,
        (true, false) => below,
        (true, true) => c == p || below,
    }
}

/// What a DevVM session can reach and use
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub network: Network,
    /// Env var in the VM -> secret name
    pub secret_env: BTreeMap<String, String>,
    /// Gets the GitHub token swap
    pub github: bool,
}

impl Access {
    pub fn from_config(c: &DevVm) -> Self {
        Self { network: c.network.clone(), secret_env: c.secret_env.clone(), github: !c.github_secret.is_empty() }
    }
}

/// The parts of `child` that are more than `parent` has, as text for the approval prompt.
/// Empty: same or stricter
pub fn widening(parent: &Access, child: &Access) -> Vec<String> {
    let mut out = Vec::new();
    let pn = &parent.network;
    if !pn.is_full() {
        if child.network.is_full() {
            out.push("any public domain (preset full)".to_string());
        } else {
            let pp = pn.patterns();
            for c in child.network.patterns() {
                if !pp.iter().any(|p| covers(p, &c)) {
                    out.push(format!("domain {c}"));
                }
            }
        }
    }
    for port in &child.network.ports {
        if !pn.ports.contains(port) {
            out.push(format!("port {port}"));
        }
    }
    for (var, name) in &child.secret_env {
        if parent.secret_env.get(var) != Some(name) {
            out.push(format!("secret {name} as {var}"));
        }
    }
    if child.github && !parent.github {
        out.push("GitHub token".to_string());
    }
    out
}

/// Access for a new session from a project table. A remote client picks the folder,
/// so it never gets more than the `[devvm]` access
pub fn project_access(profile: Profile, base: &Access, project: Access, name: Option<&str>) -> Result<Access, String> {
    if profile == Profile::Owner {
        return Ok(project);
    }
    let wider = widening(base, &project);
    if wider.is_empty() {
        return Ok(project);
    }
    Err(format!("project {} has more access than remote clients may use: {}", name.unwrap_or("?"), wider.join(", ")))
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

    #[test]
    fn agent_never_naked() {
        assert!(agent_may_create(Isolation::Naked).is_err());
        assert!(agent_may_create(Isolation::DevVm).is_ok());
    }

    fn access(presets: &[&str], allow: &[&str], ports: &[u16], secrets: &[(&str, &str)], github: bool) -> Access {
        Access {
            network: Network {
                presets: presets.iter().map(|s| s.to_string()).collect(),
                allow: allow.iter().map(|s| s.to_string()).collect(),
                ports: ports.to_vec(),
            },
            secret_env: secrets.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            github,
        }
    }

    #[test]
    fn same_or_stricter_needs_no_prompt() {
        let parent = access(&["agent", "github"], &["*.example.org"], &[443, 80], &[("TOKEN", "claude")], true);
        assert!(widening(&parent, &parent).is_empty());
        let less = access(&["agent"], &["a.example.org", "*.b.example.org"], &[443], &[], false);
        assert!(widening(&parent, &less).is_empty());
        // A preset domain named one by one is the same access
        let explicit = access(&[], &["api.anthropic.com", "GitHub.com."], &[443], &[], false);
        assert!(widening(&parent, &explicit).is_empty());
        let none = access(&["none"], &[], &[], &[], false);
        assert!(widening(&parent, &none).is_empty());
    }

    #[test]
    fn wider_is_listed() {
        let parent = access(&["agent"], &["*.example.org"], &[443], &[("TOKEN", "claude")], false);
        let w = widening(&parent, &access(&["agent", "registries"], &[], &[443], &[], false));
        assert!(w.contains(&"domain pypi.org".to_string()));
        assert_eq!(widening(&parent, &access(&[], &["example.org"], &[443], &[], false)), ["domain example.org"]);
        assert_eq!(
            widening(&parent, &access(&[], &["evilexample.org"], &[443], &[], false)),
            ["domain evilexample.org"]
        );
        assert_eq!(widening(&parent, &access(&["full"], &[], &[443], &[], false)), ["any public domain (preset full)"]);
        assert_eq!(widening(&parent, &access(&[], &[], &[22], &[], false)), ["port 22"]);
        assert_eq!(
            widening(&parent, &access(&[], &[], &[], &[("TOKEN", "github")], false)),
            ["secret github as TOKEN"]
        );
        assert_eq!(widening(&parent, &access(&[], &[], &[], &[], true)), ["GitHub token"]);
        let full = access(&["full"], &[], &[443], &[], false);
        assert!(widening(&full, &access(&[], &["any.where.net"], &[443], &[], false)).is_empty());
    }

    #[test]
    fn wildcard_cover() {
        assert!(covers("*.a.com", "x.a.com"));
        assert!(covers("*.a.com", "*.x.a.com"));
        assert!(covers("*.a.com", "*.a.com"));
        assert!(!covers("*.a.com", "a.com"));
        assert!(!covers("*.a.com", "xa.com"));
        assert!(!covers("a.com", "*.a.com"));
        assert!(!covers("x.a.com", "a.com"));
    }

    #[test]
    fn domain_patterns() {
        assert!(valid_domain_pattern("pypi.org"));
        assert!(valid_domain_pattern("*.example.org"));
        for bad in
            ["", "localhost", "*.com.", "a..b", "-a.com", "a b.com", "1.2.3.4:80", "*", "x.*.com", "A.com", "1.2.3.4"]
        {
            assert!(!valid_domain_pattern(bad), "{bad}");
        }
    }

    #[test]
    fn remote_never_gets_wider_project_access() {
        let base = access(&["agent", "github"], &[], &[443, 80], &[("TOKEN", "claude")], true);
        let wide = access(&["agent", "registries"], &[], &[443], &[("TOKEN", "claude")], true);
        let narrow = access(&["agent"], &[], &[443], &[], false);
        assert_eq!(project_access(Profile::Owner, &base, wide.clone(), Some("web")), Ok(wide.clone()));
        let e = project_access(Profile::Remote, &base, wide, Some("web")).unwrap_err();
        assert!(e.contains("project web") && e.contains("domain pypi.org"), "{e}");
        assert_eq!(project_access(Profile::Remote, &base, narrow.clone(), Some("docs")), Ok(narrow));
    }
}
