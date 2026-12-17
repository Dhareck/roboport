//! Agent API in the runner: checks requests from `roboport-agent` in a DevVM.
//! The asking session comes from the VM link that carried the request, never from the request

use std::collections::BTreeMap;
use std::time::Instant;

use roboport_core::config::{Config, Network};
use roboport_core::policy::{self, Access, PRESETS};
use roboport_proto::agent::*;
use roboport_proto::{CommandSpec, Isolation};

pub const MAX_NAME: usize = 64;
pub const MAX_PROMPT: usize = 8 * 1024;
pub const MAX_DOMAINS: usize = 32;
pub const MAX_PORTS: usize = 8;
pub const MAX_SECRETS: usize = 16;
/// Live sessions that one session may start
pub const MAX_CHILDREN: usize = 4;
/// Helpers of helpers of helpers, no deeper
pub const MAX_DEPTH: u8 = 3;
/// Seconds before an open approval is denied
pub const APPROVAL_TIMEOUT: u64 = 300;

const BURST: f64 = 5.0;
const REFILL_SECS: f64 = 3.0;

/// Token bucket: `BURST` requests at once, then 1 per `REFILL_SECS`
pub struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Default for Bucket {
    fn default() -> Self {
        Self { tokens: BURST, last: Instant::now() }
    }
}

impl Bucket {
    pub fn take(&mut self, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + dt / REFILL_SECS).min(BURST);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// A checked request for a new session
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPlan {
    pub name: String,
    pub command: CommandSpec,
    pub access: Access,
    /// More than the parent has; empty means no approval
    pub wider: Vec<String>,
}

/// Why a request fails: the rule says no, or the request is bad
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Denied(String),
    Bad(String),
}

impl From<Refusal> for AgentReply {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::Denied(m) => AgentReply::Denied(m),
            Refusal::Bad(m) => AgentReply::Error(m),
        }
    }
}

fn deny(msg: impl Into<String>) -> Refusal {
    Refusal::Denied(msg.into())
}

fn bad(msg: impl Into<String>) -> Refusal {
    Refusal::Bad(msg.into())
}

/// One line, no control characters, cut to `max` characters
pub fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = flat.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > max {
        clean.chars().take(max.saturating_sub(3)).collect::<String>() + "..."
    } else {
        clean
    }
}

fn check_network(n: NetworkReq) -> Result<Network, Refusal> {
    if n.presets.len() > PRESETS.len() || n.allow.len() > MAX_DOMAINS || n.ports.len() > MAX_PORTS {
        return Err(bad("too many presets, domains or ports"));
    }
    for p in &n.presets {
        if !PRESETS.contains(&p.as_str()) {
            return Err(bad(format!("unknown preset {:?}", one_line(p, 32))));
        }
    }
    let mut allow = Vec::new();
    for d in &n.allow {
        let d = d.trim().trim_end_matches('.').to_ascii_lowercase();
        if !policy::valid_domain_pattern(&d) {
            return Err(bad(format!("bad domain {:?}", one_line(&d, 64))));
        }
        allow.push(d);
    }
    if n.ports.contains(&0) {
        return Err(bad("port 0 is not valid"));
    }
    let mut ports = n.ports;
    ports.sort_unstable();
    ports.dedup();
    Ok(Network { presets: n.presets, allow, ports })
}

/// Checks a create request against the config and the access of the parent. Does not decide on approval
pub fn plan_child(config: &Config, parent: &Access, c: AgentCreate) -> Result<ChildPlan, Refusal> {
    policy::agent_may_create(c.isolation).map_err(deny)?;
    debug_assert_eq!(c.isolation, Isolation::DevVm);
    let name = match c.name.as_deref().map(str::trim) {
        Some(n) if n.chars().count() > MAX_NAME => return Err(bad(format!("name longer than {MAX_NAME} characters"))),
        Some(n) if !n.is_empty() => one_line(n, MAX_NAME),
        _ => "helper".to_string(),
    };
    let prompt = c.prompt.filter(|p| !p.trim().is_empty());
    if prompt.as_ref().is_some_and(|p| p.len() > MAX_PROMPT) {
        return Err(bad(format!("prompt longer than {MAX_PROMPT} bytes")));
    }
    let command = match c.harness {
        Some(h) if config.harness.contains_key(&h) => CommandSpec::Harness { name: h, prompt },
        Some(h) => return Err(bad(format!("unknown harness {:?}", one_line(&h, 32)))),
        None if prompt.is_some() => return Err(bad("a prompt needs a harness")),
        None => CommandSpec::Shell,
    };
    let network = match c.network {
        Some(n) => check_network(n)?,
        None => parent.network.clone(),
    };
    let secret_env = match c.secrets {
        None => parent.secret_env.clone(),
        Some(list) if list.len() > MAX_SECRETS => return Err(bad("too many secrets")),
        Some(list) => {
            let mut map = BTreeMap::new();
            for var in list {
                let Some(name) = parent.secret_env.get(&var).or_else(|| config.devvm.secret_env.get(&var)) else {
                    return Err(bad(format!("no secret is set up for {:?}", one_line(&var, 64))));
                };
                map.insert(var, name.clone());
            }
            map
        }
    };
    let github = c.github.unwrap_or(parent.github);
    if github && config.devvm.github_secret.is_empty() {
        return Err(bad("no GitHub token is set up"));
    }
    let access = Access { network, secret_env, github };
    let wider = policy::widening(parent, &access);
    Ok(ChildPlan { name, command, access, wider })
}

pub fn access_info(a: &Access) -> AccessInfo {
    AccessInfo {
        presets: a.network.presets.clone(),
        allow: a.network.allow.clone(),
        ports: a.network.ports.clone(),
        secrets: a.secret_env.keys().cloned().collect(),
        github: a.github,
    }
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() { "none".into() } else { items.join(", ") }
}

/// Text of the approval prompt. All of it comes from checked values
pub fn approval_lines(parent_name: &str, parent: &Access, plan: &ChildPlan) -> (String, Vec<ApprovalLine>) {
    let title =
        format!("DevVM session \"{}\" asks for a new DevVM session with more access", one_line(parent_name, 40));
    let line = |text: String| ApprovalLine { wider: false, text };
    let program = match &plan.command {
        CommandSpec::Harness { name, .. } => name.clone(),
        _ => "shell".into(),
    };
    let net = &plan.access.network;
    let ports: Vec<String> = net.ports.iter().map(u16::to_string).collect();
    let mut lines = vec![
        line(format!("name: {}   program: {program}", plan.name)),
        line(format!(
            "asking session has: presets {}; domains {}; secrets {}; GitHub {}",
            list_or_none(&parent.network.presets),
            list_or_none(&parent.network.allow),
            list_or_none(&parent.secret_env.keys().cloned().collect::<Vec<_>>()),
            if parent.github { "yes" } else { "no" }
        )),
        line(format!(
            "new session gets: presets {}; domains {}; ports {}; secrets {}; GitHub {}",
            list_or_none(&net.presets),
            list_or_none(&net.allow),
            list_or_none(&ports),
            list_or_none(&plan.access.secret_env.keys().cloned().collect::<Vec<_>>()),
            if plan.access.github { "yes" } else { "no" }
        )),
    ];
    if let CommandSpec::Harness { prompt: Some(p), .. } = &plan.command {
        lines.push(line(format!("prompt: {}", one_line(p, 200))));
    }
    lines.extend(plan.wider.iter().map(|w| ApprovalLine { wider: true, text: format!("+ {w}") }));
    (title, lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn parent() -> Access {
        Access::from_config(&Config::default().devvm)
    }

    fn create() -> AgentCreate {
        AgentCreate {
            name: Some("helper".into()),
            harness: None,
            prompt: None,
            isolation: Isolation::DevVm,
            network: None,
            secrets: None,
            github: None,
        }
    }

    #[test]
    fn same_access_by_default() {
        let p = plan_child(&Config::default(), &parent(), create()).unwrap();
        assert!(p.wider.is_empty());
        assert_eq!(p.access, parent());
        assert_eq!(p.command, CommandSpec::Shell);
    }

    #[test]
    fn naked_is_denied() {
        let c = AgentCreate { isolation: Isolation::Naked, ..create() };
        assert!(matches!(plan_child(&Config::default(), &parent(), c), Err(Refusal::Denied(_))));
    }

    #[test]
    fn wider_network_needs_approval() {
        let net = NetworkReq { presets: vec!["agent".into()], allow: vec!["PyPI.org.".into()], ports: vec![443] };
        let c = AgentCreate { network: Some(net), ..create() };
        let p = plan_child(&Config::default(), &parent(), c).unwrap();
        assert_eq!(p.wider, ["domain pypi.org"]);
        let (_, lines) = approval_lines("parent", &parent(), &p);
        assert!(lines.iter().any(|l| l.wider && l.text == "+ domain pypi.org"));
    }

    #[test]
    fn stricter_needs_no_approval() {
        let net = NetworkReq { presets: vec!["agent".into()], allow: vec![], ports: vec![443] };
        let c = AgentCreate { network: Some(net), secrets: Some(vec![]), github: Some(false), ..create() };
        let p = plan_child(&Config::default(), &parent(), c).unwrap();
        assert!(p.wider.is_empty());
        assert!(p.access.secret_env.is_empty());
    }

    #[test]
    fn bad_fields_are_errors() {
        let cfg = Config::default();
        let err = |c: AgentCreate| matches!(plan_child(&cfg, &parent(), c), Err(Refusal::Bad(_)));
        let net = |allow: &str, preset: &str, port: u16| NetworkReq {
            presets: vec![preset.into()],
            allow: vec![allow.into()],
            ports: vec![port],
        };
        assert!(err(AgentCreate { name: Some("x".repeat(65)), ..create() }));
        assert!(err(AgentCreate { harness: Some("nope".into()), ..create() }));
        assert!(err(AgentCreate { prompt: Some("hi".into()), ..create() }));
        assert!(err(AgentCreate { harness: Some("claude".into()), prompt: Some("x".repeat(9000)), ..create() }));
        assert!(err(AgentCreate { network: Some(net("10.0.0.1", "agent", 443)), ..create() }));
        assert!(err(AgentCreate { network: Some(net("a\u{1b}.com", "agent", 443)), ..create() }));
        assert!(err(AgentCreate { network: Some(net("ok.com", "everything", 443)), ..create() }));
        assert!(err(AgentCreate { network: Some(net("ok.com", "agent", 0)), ..create() }));
        assert!(err(AgentCreate { secrets: Some(vec!["HOME".into()]), ..create() }));
        let many = NetworkReq { presets: vec![], allow: vec!["a.com".into(); 33], ports: vec![] };
        assert!(err(AgentCreate { network: Some(many), ..create() }));
    }

    #[test]
    fn helper_can_keep_a_project_secret() {
        let mut p = parent();
        p.secret_env.insert("PROJECT_KEY".into(), "proj".into());
        let c = AgentCreate { secrets: Some(vec!["PROJECT_KEY".into()]), ..create() };
        let plan = plan_child(&Config::default(), &p, c).unwrap();
        assert!(plan.wider.is_empty());
        assert_eq!(plan.access.secret_env["PROJECT_KEY"], "proj");
        // The default parent has no such secret and the config does not name it
        let c = AgentCreate { secrets: Some(vec!["PROJECT_KEY".into()]), ..create() };
        assert!(plan_child(&Config::default(), &parent(), c).is_err());
    }

    #[test]
    fn name_is_cleaned() {
        let c = AgentCreate { name: Some("a\nb\x1b[31m".into()), ..create() };
        assert_eq!(plan_child(&Config::default(), &parent(), c).unwrap().name, "a b[31m");
    }

    #[test]
    fn rate_limit() {
        let t0 = Instant::now();
        let mut b = Bucket { tokens: BURST, last: t0 };
        for _ in 0..5 {
            assert!(b.take(t0));
        }
        assert!(!b.take(t0));
        assert!(!b.take(t0 + Duration::from_secs(1)));
        assert!(b.take(t0 + Duration::from_secs(4)));
        assert!(!b.take(t0 + Duration::from_secs(4)));
    }
}
