//! One-way copy of agent config from the host home into the VM. Nothing comes back

use std::path::{Component, Path};

use anyhow::Result;

use crate::vm::GUEST_HOME;

const MAX_FILE: u64 = 10 * 1024 * 1024;
const MAX_TOTAL: u64 = 100 * 1024 * 1024;
const MAX_FILES: usize = 5000;

/// Names that must never leave the host
fn forbidden(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("credential")
        || n.contains("secret")
        || n == ".claude.json"
        || n == "auth.json"
        || n == ".netrc"
        || n.starts_with(".env")
        || n.starts_with("id_")
        || [".pem", ".key", ".p12", ".pfx", ".kdbx"].iter().any(|e| n.ends_with(e))
}

/// Folders of keys and logins: a link that points into one is never followed
const SENSITIVE_DIRS: [&str; 6] = [".ssh", ".gnupg", ".aws", ".kube", ".docker", "gcloud"];

/// The real place of a link. A link can name a harmless file and point to a key
fn target_ok(host: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(host) else { return false };
    let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    !forbidden(&name) && !real.components().any(|c| SENSITIVE_DIRS.iter().any(|d| c.as_os_str() == *d))
}

fn relative_ok(rel: &str) -> bool {
    let p = Path::new(rel);
    !rel.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

struct Collector {
    files: Vec<(String, Vec<u8>)>,
    total: u64,
    skipped: Vec<String>,
}

impl Collector {
    fn add(&mut self, host: &Path, rel: &Path, depth: usize) {
        // The default list names files of several agents; a missing one is no news
        if std::fs::symlink_metadata(host).is_err() {
            return;
        }
        let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if forbidden(&name) || self.files.len() >= MAX_FILES {
            self.skipped.push(rel.display().to_string());
            return;
        }
        // Follows symlinks: dotfile managers link files into the home
        if !target_ok(host) {
            self.skipped.push(rel.display().to_string());
            return;
        }
        let Ok(meta) = std::fs::metadata(host) else { return };
        if meta.is_dir() {
            if depth > 8 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(host) else { return };
            for e in entries.flatten() {
                self.add(&e.path(), &rel.join(e.file_name()), depth + 1);
            }
        } else if meta.is_file() {
            if meta.len() > MAX_FILE || self.total + meta.len() > MAX_TOTAL {
                self.skipped.push(rel.display().to_string());
                return;
            }
            if let Ok(data) = std::fs::read(host) {
                self.total += data.len() as u64;
                self.files.push((format!("{GUEST_HOME}/{}", rel.display()), data));
            }
        }
    }
}

/// Files for the VM, and the entries that were skipped
pub fn collect(list: &[String], host_home: &Path) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let mut c = Collector { files: Vec::new(), total: 0, skipped: Vec::new() };
    for rel in list {
        let rel = rel.trim_start_matches("~/");
        if !relative_ok(rel) {
            c.skipped.push(rel.to_string());
            continue;
        }
        c.add(&host_home.join(rel), Path::new(rel), 0);
    }
    (c.files, c.skipped)
}

/// Files under the home folder that the Claude status line command names, like `~/.claude/statusline.sh`
pub fn statusline_files(host_home: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read(host_home.join(".claude/settings.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&text) else { return Vec::new() };
    let Some(cmd) = v.pointer("/statusLine/command").and_then(|c| c.as_str()) else { return Vec::new() };
    let home = host_home.to_string_lossy();
    cmd.split_whitespace()
        .map(|w| w.trim_matches(|c| c == '"' || c == '\''))
        .filter_map(|w| {
            ["~/", "$HOME/", "${HOME}/"]
                .iter()
                .find_map(|p| w.strip_prefix(p))
                .or_else(|| w.strip_prefix(home.as_ref()).and_then(|r| r.strip_prefix('/')))
                .map(String::from)
        })
        // A status line script lives in a config or bin folder, never in a folder like ~/.ssh
        .filter(|rel| [".claude/", ".config/", ".local/bin/", "bin/"].iter().any(|d| rel.starts_with(d)))
        .filter(|rel| host_home.join(rel).is_file())
        .collect()
}

/// Minimal `~/.claude.json`: onboarding done, the work dir trusted, the host theme
pub fn claude_state(host_home: &Path, workdir: &str) -> Result<(String, Vec<u8>)> {
    let theme = std::fs::read(host_home.join(".claude.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("theme").and_then(|t| t.as_str()).map(String::from));
    let mut state = serde_json::json!({
        "hasCompletedOnboarding": true,
        "projects": { workdir: { "hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true } },
    });
    if let Some(t) = theme {
        state["theme"] = serde_json::Value::String(t);
    }
    Ok((format!("{GUEST_HOME}/.claude.json"), serde_json::to_vec_pretty(&state)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_copies_credentials() {
        let home = std::env::temp_dir().join(format!("roboport-sync-test-{}", std::process::id()));
        let claude = home.join(".claude");
        std::fs::create_dir_all(claude.join("agents")).unwrap();
        std::fs::write(claude.join("settings.json"), "{}").unwrap();
        std::fs::write(claude.join(".credentials.json"), "TOKEN").unwrap();
        std::fs::write(claude.join("agents/a.md"), "agent").unwrap();
        std::fs::write(home.join(".claude.json"), r#"{"theme":"dark","oauthAccount":{"x":1}}"#).unwrap();
        let list = vec![".claude".to_string(), "../etc/passwd".to_string(), ".claude.json".to_string()];
        let (files, skipped) = collect(&list, &home);
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"/home/agent/.claude/settings.json"));
        assert!(paths.contains(&"/home/agent/.claude/agents/a.md"));
        assert!(!paths.iter().any(|p| p.contains("credentials") || p.ends_with(".claude.json")));
        assert!(skipped.iter().any(|s| s.contains("credentials")));
        assert!(skipped.iter().any(|s| s.contains("passwd")));
        // A link with a harmless name to a key is not copied
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "KEY").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), claude.join("notes.md")).unwrap();
        std::fs::write(claude.join(".env"), "A=1").unwrap();
        let (files, skipped) = collect(&[".claude".to_string()], &home);
        assert!(!files.iter().any(|(p, d)| p.ends_with("notes.md") || p.ends_with(".env") || d == b"KEY"));
        assert!(skipped.iter().any(|s| s.ends_with("notes.md")) && skipped.iter().any(|s| s.ends_with(".env")));
        std::fs::remove_file(claude.join("notes.md")).unwrap();
        std::fs::write(claude.join("statusline.sh"), "echo hi").unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id"), "KEY").unwrap();
        std::fs::write(
            claude.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"bash ~/.claude/statusline.sh --x $HOME/missing.sh ~/.ssh/id"}}"#,
        )
        .unwrap();
        assert_eq!(statusline_files(&home), vec![".claude/statusline.sh".to_string()]);
        let (_, state) = claude_state(&home, "/home/agent/proj").unwrap();
        let s = String::from_utf8(state).unwrap();
        assert!(s.contains("\"theme\": \"dark\"") && !s.contains("oauthAccount"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn pi_logins_stay_on_the_host_and_missing_entries_are_quiet() {
        let home = std::env::temp_dir().join(format!("roboport-sync-pi-{}", std::process::id()));
        let agent = home.join(".pi/agent");
        std::fs::create_dir_all(agent.join("skills/x")).unwrap();
        std::fs::write(agent.join("settings.json"), "{}").unwrap();
        std::fs::write(agent.join("auth.json"), "TOKEN").unwrap();
        std::fs::write(agent.join("skills/x/SKILL.md"), "skill").unwrap();
        let (files, skipped) = collect(&[".pi/agent".to_string(), ".pi/agent/themes".to_string()], &home);
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"/home/agent/.pi/agent/settings.json"));
        assert!(paths.contains(&"/home/agent/.pi/agent/skills/x/SKILL.md"));
        assert!(!paths.iter().any(|p| p.ends_with("auth.json")));
        assert_eq!(skipped, vec![".pi/agent/auth.json".to_string()]);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
