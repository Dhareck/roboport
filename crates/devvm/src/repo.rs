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
        let data = tokio::fs::read(&bundle).await?;
        let _ = tokio::fs::remove_file(&bundle).await;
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
    // The folder is mounted in the VMM container: a link that the VM planted must not take the write
    let _ = tokio::fs::remove_file(&local).await;
    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&local).await?;
    tokio::io::AsyncWriteExt::write_all(&mut file, &data).await?;
    drop(file);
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

/// Largest diff and stat that the runner reads from the VM, in bytes
pub const MAX_DIFF: usize = 512 * 1024;
pub const MAX_STAT: usize = 64 * 1024;

/// What the VM says about its branch. All values are claims of the VM, not proof
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Meta {
    pub tip: String,
    /// Commits between the base and the tip
    pub commits: u32,
    /// Changed files that are not committed
    pub dirty: u32,
    /// The base is an ancestor of the tip
    pub ancestor: bool,
    /// Commits that are in the tip but not in the host tip; None when the VM does not know the host tip
    pub host_count: Option<u32>,
}

/// Raw bytes from the VM. Clean them before any client sees them
#[derive(Debug, Clone, Default)]
pub struct RawReview {
    pub meta: Meta,
    pub stat: Vec<u8>,
    pub diff: Vec<u8>,
    pub truncated: bool,
}

/// Shell script that runs in the VM: git only reads there. The output goes to files in `stage`,
/// each one cut by `head -c`, so the host never reads more than the limits
pub fn review_script(stage: &str, branch: &str, base: &str, host_tip: Option<&str>, with_diff: bool) -> String {
    let mut s = format!(
        "set -e\nexport GIT_PAGER=cat\nS={stage}\nmkdir -p \"$S\"\nB={b}\nBASE={base}\nHOST={host}\n",
        stage = sq(stage),
        b = sq(&format!("refs/heads/{branch}")),
        base = sq(base),
        host = sq(host_tip.unwrap_or("")),
    );
    s += "TIP=$(git rev-parse --verify \"$B^{commit}\")\n";
    // An empty repo has the empty tree as base
    s += "if [ \"$(git cat-file -t \"$BASE\")\" = commit ]; then\n";
    s += "  COUNT=$(git rev-list --count \"$BASE..$TIP\")\n";
    s += "  if git merge-base --is-ancestor \"$BASE\" \"$TIP\"; then ANC=1; else ANC=0; fi\n";
    s += "else\n  COUNT=$(git rev-list --count \"$TIP\")\n  ANC=1\nfi\n";
    s += "DIRTY=$(git status --porcelain | wc -l)\n";
    s += "HC=-\nif [ -n \"$HOST\" ]; then HC=$(git rev-list --count \"$TIP\" \"^$HOST\" 2>/dev/null) || HC=-; fi\n";
    s += "printf 'tip=%s\\ncommits=%s\\ndirty=%s\\nancestor=%s\\nhost_count=%s\\n' \"$TIP\" \"$COUNT\" \"$DIRTY\" \"$ANC\" \"$HC\" > \"$S/review.meta\"\n";
    if with_diff {
        let d = "git -c core.quotePath=false -c color.ui=never diff --no-color --no-ext-diff --no-textconv -M --src-prefix=a/ --dst-prefix=b/";
        s += &format!(
            "{d} --stat=120 --stat-count=200 \"$BASE\" \"$TIP\" | head -c {} > \"$S/review.stat\"\n",
            MAX_STAT + 1
        );
        s += &format!("{d} \"$BASE\" \"$TIP\" | head -c {} > \"$S/review.diff\"\n", MAX_DIFF + 1);
    }
    s
}

pub fn parse_meta(text: &str) -> Option<Meta> {
    let mut m = Meta::default();
    let mut seen = 0;
    for line in text.lines() {
        let (k, v) = line.split_once('=')?;
        match k {
            "tip" => {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                m.tip = v.into();
            }
            "commits" => m.commits = v.trim().parse().ok()?,
            "dirty" => m.dirty = v.trim().parse().ok()?,
            "ancestor" => m.ancestor = v.trim() == "1",
            "host_count" => m.host_count = v.trim().parse().ok(),
            _ => continue,
        }
        seen += 1;
    }
    (seen == 5).then_some(m)
}

/// Cuts at the last newline before `limit`. Returns the kept bytes and whether bytes were cut
pub fn cut_at_line(mut data: Vec<u8>, limit: usize) -> (Vec<u8>, bool) {
    if data.len() <= limit {
        return (data, false);
    }
    data.truncate(limit);
    let keep = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    data.truncate(keep);
    (data, true)
}

/// Commits that are in the VM branch and not in the host branch. Over-counts when it cannot tell
pub fn unfetched(meta: &Meta, host_tip: Option<&str>) -> u32 {
    match host_tip {
        Some(h) if h == meta.tip => 0,
        Some(_) => meta.host_count.unwrap_or(meta.commits),
        None => meta.commits,
    }
}

/// Tip of the session branch in the host repo; reads a ref only
pub async fn host_tip(r: &RepoSetup) -> Option<String> {
    let rev = format!("refs/heads/{}^{{commit}}", r.branch);
    git_str(&r.host_root, &["rev-parse", "--verify", "-q", &rev]).await
}

/// Reads tip, counts, stat and diff of the session branch in the VM. `host_tip` comes from `host_tip`
pub async fn review(vm: &VmHandle, r: &RepoSetup, host_tip: Option<&str>, with_diff: bool) -> Result<RawReview> {
    let base = r.base.get().context("the VM is not ready")?;
    let script = review_script(STAGE, &r.branch, base, host_tip, with_diff);
    let (code, out) = vm.run(vec!["/bin/sh".into(), "-c".into(), script], &r.guest_dir()).await?;
    if code != 0 {
        bail!("git in the VM failed: {}", roboport_proto::text::clean_text(&out).text.trim());
    }
    let meta = vm.read_file(&format!("{STAGE}/review.meta")).await?;
    let meta = parse_meta(&String::from_utf8_lossy(&meta)).context("the VM sent a bad answer")?;
    if !with_diff {
        return Ok(RawReview { meta, ..Default::default() });
    }
    let (stat, stat_cut) = cut_at_line(vm.read_file(&format!("{STAGE}/review.stat")).await?, MAX_STAT);
    let (diff, diff_cut) = cut_at_line(vm.read_file(&format!("{STAGE}/review.diff")).await?, MAX_DIFF);
    Ok(RawReview { meta, stat, diff, truncated: stat_cut || diff_cut })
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
    fn meta_and_counts() {
        let m = parse_meta("tip=abc123\ncommits=3\ndirty=1\nancestor=1\nhost_count=-\n").unwrap();
        assert_eq!((m.commits, m.dirty, m.ancestor, m.host_count), (3, 1, true, None));
        assert!(parse_meta("tip=abc\ncommits=x\n").is_none());
        assert!(parse_meta("tip=;rm\ncommits=1\ndirty=0\nancestor=1\nhost_count=1\n").is_none());
        assert!(parse_meta("tip=abc\ncommits=1\n").is_none());
        let mut m = Meta { tip: "t2".into(), commits: 5, host_count: Some(2), ..Default::default() };
        assert_eq!(unfetched(&m, Some("t2")), 0);
        assert_eq!(unfetched(&m, Some("t1")), 2);
        assert_eq!(unfetched(&m, None), 5);
        // The VM does not know the host tip: over-count
        m.host_count = None;
        assert_eq!(unfetched(&m, Some("t1")), 5);
    }

    #[test]
    fn cut_keeps_whole_lines() {
        assert_eq!(cut_at_line(b"ab\ncd\n".to_vec(), 6), (b"ab\ncd\n".to_vec(), false));
        assert_eq!(cut_at_line(b"ab\ncd\nef".to_vec(), 7), (b"ab\ncd\n".to_vec(), true));
        assert_eq!(cut_at_line(b"abcdefgh".to_vec(), 4), (Vec::new(), true));
    }

    /// Runs the script with the local shell in a temp repo, like the VM does
    #[test]
    fn script_runs_with_real_git() {
        let root = tmp("script");
        sh(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a"), "one\n").unwrap();
        sh(&root, &["add", "a"]);
        sh(&root, &["commit", "-qm", "one"]);
        let base = sh(&root, &["rev-parse", "HEAD"]);
        let branch = "roboport/it's-1-abcd";
        sh(&root, &["checkout", "-q", "-b", branch]);
        // A hostile file name and a diff driver that must not run
        std::fs::write(root.join("a"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("b\u{1b}]0;x\u{7}"), "x\n").unwrap();
        std::fs::write(root.join(".gitattributes"), "* diff=evil\n").unwrap();
        sh(&root, &["config", "diff.evil.textconv", "touch ran-textconv; cat"]);
        sh(&root, &["config", "diff.external", "touch ran-external"]);
        sh(&root, &["add", "-A"]);
        sh(&root, &["commit", "-qm", "two"]);
        std::fs::write(root.join("dirty"), "d").unwrap();
        let tip = sh(&root, &["rev-parse", "HEAD"]);
        let stage = root.join(".stage");
        let script = review_script(stage.to_str().unwrap(), branch, &base, Some(&base), true);
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(&script).current_dir(&root).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let meta = parse_meta(&std::fs::read_to_string(stage.join("review.meta")).unwrap()).unwrap();
        assert_eq!((meta.tip.as_str(), meta.commits, meta.dirty, meta.ancestor), (tip.as_str(), 1, 1, true));
        assert_eq!(meta.host_count, Some(1));
        let diff = std::fs::read_to_string(stage.join("review.diff")).unwrap();
        assert!(diff.contains("+two"), "{diff}");
        assert!(std::fs::read_to_string(stage.join("review.stat")).unwrap().contains("changed"));
        assert!(!root.join("ran-textconv").exists() && !root.join("ran-external").exists());
        // A base that is the empty tree counts all commits
        let empty = sh(&root, &["hash-object", "-t", "tree", "/dev/null"]);
        let script = review_script(stage.to_str().unwrap(), branch, &empty, None, false);
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(&script).current_dir(&root).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let meta = parse_meta(&std::fs::read_to_string(stage.join("review.meta")).unwrap()).unwrap();
        assert_eq!(meta.commits, 2);
        // The output limit cuts the file
        std::fs::write(root.join("big"), "x\n".repeat(MAX_DIFF)).unwrap();
        sh(&root, &["add", "big"]);
        sh(&root, &["commit", "-qm", "big"]);
        let script = review_script(stage.to_str().unwrap(), branch, &base, None, true);
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(&script).current_dir(&root).output().unwrap();
        assert!(out.status.success());
        let size = std::fs::metadata(stage.join("review.diff")).unwrap().len() as usize;
        assert_eq!(size, MAX_DIFF + 1);
        let _ = std::fs::remove_dir_all(&root);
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
