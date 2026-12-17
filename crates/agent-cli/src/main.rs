//! `roboport-agent`: asks the runner for actions from inside a DevVM.
//! The runner checks each request; more access than this session has needs the approval of the user

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use roboport_proto::agent::*;
use roboport_proto::{Isolation, SessionId};

#[derive(Parser)]
#[command(name = "roboport-agent", version, about = "Ask roboport for actions from inside a DevVM")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show this session and its access
    Whoami,
    /// Start a helper session in a new DevVM. Same or less access: starts at once; more access: the user must approve
    New(NewArgs),
    /// List the sessions that this session started
    Ls,
    /// Stop a session that this session started
    Kill { id: SessionId },
    /// Tell roboport that this session is finished. It only collapses the session in the IDE
    Done {
        /// A short text for the user, shown in a notification
        #[arg(long)]
        recap: Option<String>,
    },
}

#[derive(clap::Args, Default)]
struct NewArgs {
    /// Session name
    #[arg(long)]
    name: Option<String>,
    /// Harness from the runner config, for example `claude`; without it the session runs a shell
    #[arg(long)]
    harness: Option<String>,
    /// Add a domain to the network access of this session ("*.example.com" for subdomains)
    #[arg(long = "allow", value_name = "DOMAIN")]
    allow: Vec<String>,
    /// Add a network preset: agent, github, registries, full
    #[arg(long = "preset", value_name = "NAME")]
    presets: Vec<String>,
    /// Add a port
    #[arg(long = "port", value_name = "PORT")]
    ports: Vec<u16>,
    /// Start from no network access, then add with --allow, --preset and --port
    #[arg(long)]
    net_reset: bool,
    /// Give only these secrets (env var names, see whoami); repeat for more
    #[arg(long = "secret", value_name = "VAR", conflicts_with = "no_secrets")]
    secrets: Vec<String>,
    /// Give no secrets
    #[arg(long)]
    no_secrets: bool,
    /// Give the GitHub token swap
    #[arg(long, conflicts_with = "no_github")]
    github: bool,
    /// Give no GitHub token
    #[arg(long)]
    no_github: bool,
    /// Ask for a naked session on the host. The runner always refuses this
    #[arg(long)]
    naked: bool,
    /// First prompt for the harness
    prompt: Vec<String>,
}

impl NewArgs {
    fn changes_network(&self) -> bool {
        self.net_reset || !self.allow.is_empty() || !self.presets.is_empty() || !self.ports.is_empty()
    }
}

fn push_new<T: PartialEq>(list: &mut Vec<T>, items: impl IntoIterator<Item = T>) {
    for i in items {
        if !list.contains(&i) {
            list.push(i);
        }
    }
}

/// The request for `new`. `base` is the access of this session, needed when the network changes
fn build_create(a: NewArgs, base: Option<&AccessInfo>) -> AgentCreate {
    let network = base.filter(|_| a.changes_network()).map(|b| {
        let mut n = if a.net_reset {
            NetworkReq::default()
        } else {
            NetworkReq { presets: b.presets.clone(), allow: b.allow.clone(), ports: b.ports.clone() }
        };
        push_new(&mut n.presets, a.presets);
        push_new(&mut n.allow, a.allow);
        push_new(&mut n.ports, a.ports);
        n
    });
    let secrets = if a.no_secrets {
        Some(Vec::new())
    } else if a.secrets.is_empty() {
        None
    } else {
        Some(a.secrets)
    };
    let prompt = a.prompt.join(" ");
    AgentCreate {
        name: a.name,
        harness: a.harness,
        prompt: (!prompt.trim().is_empty()).then_some(prompt),
        isolation: if a.naked { Isolation::Naked } else { Isolation::DevVm },
        network,
        secrets,
        github: match (a.github, a.no_github) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        },
    }
}

/// Wait this long before telling that the request waits for the user
const SLOW: Duration = Duration::from_millis(1500);

fn socket_path() -> String {
    std::env::var("ROBOPORT_AGENT_SOCKET").unwrap_or_else(|_| AGENT_SOCKET.into())
}

fn ask(req: &AgentRequest) -> Result<AgentReply, String> {
    let path = socket_path();
    let mut s =
        UnixStream::connect(&path).map_err(|e| format!("connect to {path}: {e} (is this a roboport DevVM?)"))?;
    let data = to_payload(req);
    let mut msg = (data.len() as u32).to_le_bytes().to_vec();
    msg.extend_from_slice(&data);
    s.write_all(&msg).map_err(|e| format!("send: {e}"))?;
    let mut len = [0u8; 4];
    // Only a request that waits for the user takes longer than this
    s.set_read_timeout(Some(SLOW)).map_err(|e| e.to_string())?;
    match s.read(&mut len[..1]) {
        Ok(1) => {}
        Ok(_) => return Err("no answer: the connection closed".into()),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            eprintln!("roboport-agent: this request needs more access than this session has");
            eprintln!("roboport-agent: waiting for the user to approve or deny it in the roboport IDE (max 5 minutes)");
            s.set_read_timeout(None).map_err(|e| e.to_string())?;
            s.read_exact(&mut len[..1]).map_err(|e| format!("no answer: {e}"))?;
        }
        Err(e) => return Err(format!("no answer: {e}")),
    }
    s.read_exact(&mut len[1..]).map_err(|e| format!("no answer: {e}"))?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_AGENT_MSG {
        return Err("answer too large".into());
    }
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).map_err(|e| format!("no answer: {e}"))?;
    from_payload(&buf).map_err(|e| e.to_string())
}

fn list_or_none<T: ToString>(items: &[T]) -> String {
    if items.is_empty() { "none".into() } else { items.iter().map(T::to_string).collect::<Vec<_>>().join(", ") }
}

fn print_ok(ok: AgentOk) {
    match ok {
        AgentOk::Whoami { session, name, access } => {
            println!("session: {session} ({name})");
            println!("presets: {}", list_or_none(&access.presets));
            println!("domains: {}", list_or_none(&access.allow));
            println!("ports:   {}", list_or_none(&access.ports));
            println!("secrets: {}", list_or_none(&access.secrets));
            println!("github:  {}", if access.github { "yes" } else { "no" });
        }
        AgentOk::Created(id) => println!("started session {id}"),
        AgentOk::Children(list) if list.is_empty() => println!("no sessions"),
        AgentOk::Children(list) => {
            for c in list {
                println!("{}\t{:?}\t{}", c.id, c.status, c.name);
            }
        }
        AgentOk::Killed => println!("stopped"),
        AgentOk::Done => println!("marked done"),
    }
}

fn run(cli: Cli) -> Result<AgentReply, String> {
    let req = match cli.cmd {
        Cmd::Whoami => AgentRequest::Whoami,
        Cmd::Ls => AgentRequest::ListChildren,
        Cmd::Kill { id } => AgentRequest::KillChild(id),
        Cmd::Done { recap } => AgentRequest::Done { recap },
        Cmd::New(a) => {
            let base = if a.changes_network() && !a.net_reset {
                match ask(&AgentRequest::Whoami)? {
                    AgentReply::Ok(AgentOk::Whoami { access, .. }) => Some(access),
                    other => return Ok(other),
                }
            } else {
                Some(AccessInfo { presets: vec![], allow: vec![], ports: vec![], secrets: vec![], github: false })
            };
            AgentRequest::CreateSession(build_create(a, base.as_ref()))
        }
    };
    ask(&req)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(AgentReply::Ok(ok)) => {
            print_ok(ok);
            ExitCode::SUCCESS
        }
        Ok(AgentReply::Denied(m)) => {
            eprintln!("roboport-agent: denied: {m}");
            ExitCode::from(2)
        }
        Ok(AgentReply::Error(m)) | Err(m) => {
            eprintln!("roboport-agent: error: {m}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> AccessInfo {
        AccessInfo {
            presets: vec!["agent".into()],
            allow: vec!["a.com".into()],
            ports: vec![443],
            secrets: vec!["TOKEN".into()],
            github: true,
        }
    }

    fn args(argv: &[&str]) -> NewArgs {
        let mut full = vec!["roboport-agent", "new"];
        full.extend(argv);
        match Cli::try_parse_from(full).unwrap().cmd {
            Cmd::New(a) => a,
            _ => unreachable!(),
        }
    }

    #[test]
    fn done_takes_an_optional_recap() {
        let req = |argv: &[&str]| match Cli::try_parse_from(argv).unwrap().cmd {
            Cmd::Done { recap } => recap,
            _ => unreachable!(),
        };
        assert_eq!(req(&["roboport-agent", "done"]), None);
        assert_eq!(req(&["roboport-agent", "done", "--recap", "tests pass"]).as_deref(), Some("tests pass"));
    }

    #[test]
    fn default_is_same_access() {
        let c = build_create(args(&["--name", "h"]), Some(&base()));
        assert_eq!(c.network, None);
        assert_eq!(c.secrets, None);
        assert_eq!(c.github, None);
        assert_eq!(c.isolation, Isolation::DevVm);
    }

    #[test]
    fn allow_adds_to_base() {
        let c = build_create(args(&["--allow", "pypi.org", "--allow", "a.com"]), Some(&base()));
        let n = c.network.unwrap();
        assert_eq!(n.allow, ["a.com", "pypi.org"]);
        assert_eq!(n.presets, ["agent"]);
    }

    #[test]
    fn reset_and_flags() {
        let empty = AccessInfo { presets: vec![], allow: vec![], ports: vec![], secrets: vec![], github: false };
        let c = build_create(
            args(&[
                "--net-reset",
                "--preset",
                "agent",
                "--port",
                "443",
                "--no-secrets",
                "--no-github",
                "--harness",
                "claude",
                "fix",
                "it",
            ]),
            Some(&empty),
        );
        assert_eq!(c.network.unwrap(), NetworkReq { presets: vec!["agent".into()], allow: vec![], ports: vec![443] });
        assert_eq!(c.secrets, Some(vec![]));
        assert_eq!(c.github, Some(false));
        assert_eq!(c.prompt.as_deref(), Some("fix it"));
        assert_eq!(build_create(args(&["--naked"]), None).isolation, Isolation::Naked);
    }
}
