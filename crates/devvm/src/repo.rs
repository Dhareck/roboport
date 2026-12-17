//! Project repo in a DevVM: copied in as a git bundle, results fetched back as a bundle.
//! The host never runs git on a repo that the VM can write, so no hook or config from the VM runs here

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, bail};
use tokio::process::Command;

use crate::vm::{GUEST_HOME, VmHandle};

const STAGE: &str = "/home/agent/.cache/roboport";

#[derive(Debug, Clone)]
pub struct RepoSetup {
    pub host_root: PathBuf,
    /// Directory name under the agent home
    pub dir_name: String,
    /// Branch the session works on, in the VM and on the host
    pub branch: String,
    /// HTTPS URL of the origin remote
    pub origin: Option<String>,
    /// Commit where the VM branch starts. Set by `prepare`; the host knows it, the VM cannot change it
    pub base: Arc<OnceLock<String>>,
}

/// HTTPS URL of the origin remote of a host repo
pub fn origin_url(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    https_url(String::from_utf8_lossy(&out.stdout).trim())
}

impl RepoSetup {
    pub fn guest_dir(&self) -> String {
        format!("{GUEST_HOME}/{}", self.dir_name)
    }
}

pub struct Prepared {
    pub files: Vec<(String, Vec<u8>)>,
    pub script: String,
    pub bundle_size: usize,
}

/// Branch names from session names: lower case, a-z 0-9 and -
pub fn branch_slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(|c| c.to_lowercase()) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "session".into() } else { out }
}

/// Shell single quotes
fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

async fn git(root: &Path, args: &[&str]) -> Result<(bool, Vec<u8>)> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("run git")?;
    Ok((out.status.success(), out.stdout))
}

async fn git_str(root: &Path, args: &[&str]) -> Option<String> {
    match git(root, args).await {
        Ok((true, out)) => Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// git@github.com:o/r.git -> https://github.com/o/r.git; the VM has HTTPS only.
/// User and password in the URL never go into the VM
pub fn https_url(url: &str) -> Option<String> {
    if let Some(rest) = url.strip_prefix("https://") {
        let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return (!host.is_empty()).then(|| format!("https://{host}/{path}"));
    }
    let rest = url.strip_prefix("git@").or_else(|| url.strip_prefix("ssh://git@"))?;
    let (host, path) = rest.split_once(':').or_else(|| rest.split_once('/'))?;
    Some(format!("https://{host}/{}", path.trim_start_matches('/')))
}

/// Runs on the host while the VM boots
pub async fn prepare(r: &RepoSetup, work: &Path) -> Result<Prepared> {
    let root = &r.host_root;
    let has_head = git(root, &["rev-parse", "--verify", "-q", "HEAD"]).await?.0;
    let mut files = Vec::new();
    let mut bundle_size = 0;
    let dir = r.guest_dir();
    let mut script = format!("set -e\ncd {GUEST_HOME}\n");
    if has_head {
        let bundle = work.join("repo.bundle");
        let (ok, _) = git(
            root,
            &["bundle", "create", bundle.to_str().context("non UTF-8 path")?, "HEAD", "--branches", "--tags"],
        )
        .await?;
        if !ok {
            bail!("git bundle failed in {}", root.display());
        }
        // The commit of HEAD inside the bundle is the commit that the VM branch starts from
        let heads = git(root, &["bundle", "list-heads", bundle.to_str().context("non UTF-8 path")?, "HEAD"]).await?.1;
        if let Some(id) = String::from_utf8_lossy(&heads).split_whitespace().next() {
            let _ = r.base.set(id.to_string());
        }
        let data = std::fs::read(&bundle)?;
        let _ = std::fs::remove_file(&bundle);
        bundle_size = data.len();
        files.push((format!("{STAGE}/repo.bundle"), data));
        script += &format!(
            "git clone -q {stage}/repo.bundle {d}\ncd {d}\ngit remote remove origin\n",
            stage = STAGE,
            d = sq(&dir)
        );
        // Tracked changes that are not committed yet
        let (_, patch) = git(root, &["diff", "HEAD", "--binary"]).await?;
        if !patch.is_empty() {
            files.push((format!("{STAGE}/wip.patch"), patch));
            script += &format!(
                "git apply {STAGE}/wip.patch && echo 'roboport: uncommitted changes applied (untracked files are not copied)'\n"
            );
        }
    } else {
        script += &format!("git init -q {d}\ncd {d}\n", d = sq(&dir));
        if let Some(id) = git_str(root, &["hash-object", "-t", "tree", "/dev/null"]).await {
            let _ = r.base.set(id);
        }
    }
    if let Some(url) = &r.origin {
        script += &format!("git remote add origin {}\n", sq(url));
    }
    for key in ["user.name", "user.email"] {
        if let Some(v) = git_str(root, &["config", key]).await {
            script += &format!("git config {key} {}\n", sq(&v));
        }
    }
    script += &format!("git checkout -q -b {}\nrm -rf {STAGE}\n", sq(&r.branch));
    Ok(Prepared { files, script, bundle_size })
}

/// Copies the session branch from the VM into the host repo. Returns the new tip, one line
pub async fn fetch_back(vm: &VmHandle, r: &RepoSetup) -> Result<String> {
    let out_path = format!("{STAGE}/out.bundle");
    let (code, out) = vm
        .run(
            vec![
                "/bin/sh".into(),
                "-c".into(),
                format!(
                    "mkdir -p {STAGE} && git bundle create -q {out_path} {}",
                    sq(&format!("refs/heads/{}", r.branch))
                ),
            ],
            &r.guest_dir(),
        )
        .await?;
    if code != 0 {
        bail!("git bundle in the VM failed: {}", String::from_utf8_lossy(&out).trim());
    }
    let data = vm.read_file(&out_path).await?;
    let local = vm.dir().join("fetch.bundle");
    std::fs::write(&local, &data)?;
    let refspec = format!("+refs/heads/{b}:refs/heads/{b}", b = r.branch);
    let res = Command::new("git")
        .arg("-C")
        .arg(&r.host_root)
        .args(["-c", "fetch.fsckObjects=true", "-c", "transfer.fsckObjects=true", "fetch", "--no-tags", "-q"])
        .arg(&local)
        .arg(&refspec)
        .stdin(Stdio::null())
        .output()
        .await
        .context("run git fetch")?;
    let _ = std::fs::remove_file(&local);
    if !res.status.success() {
        bail!("git fetch failed: {}", String::from_utf8_lossy(&res.stderr).trim());
    }
    Ok(git_str(&r.host_root, &["log", "--oneline", "-1", &r.branch]).await.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("roboport-repo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn setup(root: &Path) -> RepoSetup {
        RepoSetup {
            host_root: root.to_path_buf(),
            dir_name: "r".into(),
            branch: "roboport/x-1-abcd".into(),
            origin: None,
            base: Default::default(),
        }
    }

    #[tokio::test]
    async fn prepare_records_the_base_commit() {
        let root = tmp("base");
        sh(&root, &["init", "-q"]);
        std::fs::write(root.join("a"), "a").unwrap();
        sh(&root, &["add", "a"]);
        sh(&root, &["commit", "-qm", "one"]);
        let head = sh(&root, &["rev-parse", "HEAD"]);
        let r = setup(&root);
        let work = tmp("base-work");
        prepare(&r, &work).await.unwrap();
        assert_eq!(r.base.get(), Some(&head));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[tokio::test]
    async fn empty_repo_has_the_empty_tree_as_base() {
        let root = tmp("empty");
        sh(&root, &["init", "-q"]);
        let r = setup(&root);
        let work = tmp("empty-work");
        prepare(&r, &work).await.unwrap();
        assert_eq!(r.base.get(), Some(&sh(&root, &["hash-object", "-t", "tree", "/dev/null"])));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn slugs_and_urls() {
        assert_eq!(branch_slug("Fix the Login bug!"), "fix-the-login-bug");
        assert_eq!(branch_slug("///"), "session");
        assert_eq!(https_url("git@github.com:me/repo.git").as_deref(), Some("https://github.com/me/repo.git"));
        assert_eq!(https_url("ssh://git@github.com/me/repo").as_deref(), Some("https://github.com/me/repo"));
        assert_eq!(https_url("https://x.org/a").as_deref(), Some("https://x.org/a"));
        assert_eq!(https_url("/local/path"), None);
        assert_eq!(
            https_url("https://me:ghp_secret@github.com/me/repo.git").as_deref(),
            Some("https://github.com/me/repo.git")
        );
        assert_eq!(sq("it's"), r"'it'\''s'");
    }
}
