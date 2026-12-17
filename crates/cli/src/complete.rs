//! Shell completion: the `completions` command and session names for TARGET arguments

use std::ffi::OsStr;
use std::time::Duration;

use anyhow::Result;
use clap::ValueEnum;
use clap_complete::CompletionCandidate;
use clap_complete::env::Shells;
use roboport_proto::{ClientMsg, ServerMsg, SessionInfo};
use roboport_runner::conn::{self, Connection};

#[derive(Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

/// Write the script that registers completion for `roboport` in a shell
pub fn registration(shell: Shell, out: &mut dyn std::io::Write) -> Result<()> {
    let name = match shell {
        Shell::Bash => "bash",
        Shell::Zsh => "zsh",
        Shell::Fish => "fish",
    };
    let shells = Shells::builtins();
    let completer = shells.completer(name).expect("built-in shell");
    completer.write_registration("COMPLETE", "roboport", "roboport", "roboport", out)?;
    Ok(())
}

/// Names and ids of the sessions that start with `prefix`, with the status as help
fn filter_sessions(sessions: &[SessionInfo], prefix: &str) -> Vec<(String, String)> {
    let p = prefix.to_lowercase();
    let mut out = Vec::new();
    for s in sessions {
        let help = crate::status_word(s).to_owned();
        let id = s.id.to_string();
        if s.name.to_lowercase().starts_with(&p) {
            out.push((s.name.clone(), help.clone()));
        }
        // An id shows only when the user types digits, so it does not crowd the names
        if !p.is_empty() && id.starts_with(&p) {
            out.push((id, format!("{help}, {}", s.name)));
        }
    }
    out
}

/// Sessions of a running runner. Empty when no runner runs; this never starts a runner
fn running_sessions() -> Vec<SessionInfo> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return Vec::new();
    };
    let fetch = async {
        let stream = conn::try_connect_local().await?;
        let (rd, wr) = stream.into_split();
        let mut c = Connection::from_stream(rd, wr, "completion").await.ok()?;
        c.request(&ClientMsg::ListSessions, |m| match m {
            ServerMsg::Sessions(s) => Some(s),
            _ => None,
        })
        .await
        .ok()
    };
    rt.block_on(async { tokio::time::timeout(Duration::from_millis(300), fetch).await.ok().flatten() })
        .unwrap_or_default()
}

/// Ids of the archive records, with the name and the mark as help. Empty when no runner runs
pub fn archive_candidates(current: &OsStr) -> Vec<CompletionCandidate> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return Vec::new();
    };
    let fetch = async {
        let stream = conn::try_connect_local().await?;
        let (rd, wr) = stream.into_split();
        let mut c = Connection::from_stream(rd, wr, "completion").await.ok()?;
        c.request(&ClientMsg::ListArchive, |m| match m {
            ServerMsg::Archive(l) => Some(l),
            _ => None,
        })
        .await
        .ok()
    };
    let list = rt.block_on(async { tokio::time::timeout(Duration::from_millis(300), fetch).await.ok().flatten() });
    let prefix = current.to_string_lossy();
    list.unwrap_or_default()
        .into_iter()
        .filter(|a| a.id.to_string().starts_with(prefix.as_ref()))
        .map(|a| CompletionCandidate::new(a.id.to_string()).help(Some(format!("{}, {}", a.name, a.mark()).into())))
        .collect()
}

pub fn session_candidates(current: &OsStr) -> Vec<CompletionCandidate> {
    let prefix = current.to_string_lossy();
    filter_sessions(&running_sessions(), &prefix)
        .into_iter()
        .map(|(value, help)| CompletionCandidate::new(value).help(Some(help.into())))
        .collect()
}

/// Names of the `[project.NAME]` tables that start with `prefix`
fn filter_projects(names: impl Iterator<Item = String>, prefix: &str) -> Vec<String> {
    let mut out: Vec<String> = names.filter(|n| n.starts_with(prefix)).collect();
    out.sort();
    out
}

pub fn project_candidates(current: &OsStr) -> Vec<CompletionCandidate> {
    let Ok(config) = roboport_core::config::Config::load() else { return Vec::new() };
    filter_projects(config.project.keys().cloned(), &current.to_string_lossy())
        .into_iter()
        .map(CompletionCandidate::new)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use roboport_proto::AgentStatus;

    fn s(id: u64, name: &str) -> SessionInfo {
        SessionInfo { id, name: name.into(), status: AgentStatus::Working, ..Default::default() }
    }

    #[test]
    fn projects_match_by_prefix() {
        let names = ["web", "docs", "web-app"].map(String::from);
        assert_eq!(filter_projects(names.into_iter(), "we"), ["web", "web-app"]);
    }

    #[test]
    fn names_match_by_prefix_and_ignore_case() {
        let list = [s(1, "Review"), s(2, "rebuild"), s(3, "deploy")];
        let names: Vec<String> = filter_sessions(&list, "RE").into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["Review", "rebuild"]);
        assert!(filter_sessions(&list, "zzz").is_empty());
        // No prefix: all names, and no ids
        assert_eq!(filter_sessions(&list, "").len(), 3);
    }

    #[test]
    fn ids_show_when_digits_are_typed() {
        let list = [s(12, "review"), s(3, "deploy")];
        let got = filter_sessions(&list, "1");
        assert_eq!(got, [("12".to_owned(), "working, review".to_owned())]);
    }

    #[test]
    fn registration_scripts_name_the_program() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
            let mut out = Vec::new();
            registration(shell, &mut out).unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains("roboport") && text.contains("COMPLETE"), "{text}");
        }
    }
}
