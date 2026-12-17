//! The list of sessions that a runner writes to disk, so that a later runner can offer to restore it

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use roboport_core::config::Config;
use roboport_proto::SavedInfo;
use serde::{Deserialize, Serialize};

/// The offer keeps the newest entries only, so a list that nobody answers cannot grow without end
pub const MAX_OFFER: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub name: String,
    /// The user gave the name
    pub named: bool,
    pub cwd: PathBuf,
    pub harness: Option<String>,
    /// Tab names; the first tab runs the harness or the shell
    pub tabs: Vec<String>,
    /// A DevVM session cannot restart, only its branch is left
    pub devvm: bool,
    pub branch: Option<String>,
    /// Conversation id from a Claude hook; None when no hook reported one
    #[serde(default)]
    pub claude_session: Option<String>,
}

impl SavedSession {
    pub fn info(&self, id: u64, config: &Config) -> SavedInfo {
        SavedInfo {
            id,
            name: self.name.clone(),
            cwd: self.cwd.clone(),
            harness: self.harness.clone(),
            devvm: self.devvm,
            branch: self.branch.clone(),
            resumes: self
                .harness
                .as_ref()
                .and_then(|h| config.harness.get(h))
                .is_some_and(|h| !h.continue_args.is_empty()),
        }
    }
}

/// Both lists are in one file, so each change of the two lists is one atomic write
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    /// The sessions of the running runner
    pub live: Vec<SavedSession>,
    /// The sessions of earlier runners that the user can start again
    pub offer: Vec<SavedSession>,
}

struct Inner {
    /// With ids for clients
    offer: Vec<(u64, SavedSession)>,
    /// The live list in the file
    live: Vec<SavedSession>,
    /// Set at shutdown, so the empty list of a stopped runner is never saved
    frozen: bool,
}

/// The saved lists of a runner. One lock covers the file and the lists; take it before the state lock
pub struct Saved {
    /// None in tests: nothing goes to disk
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

impl Saved {
    /// Reads the file of the last runner and moves its live list into the offer
    pub fn open(dir: Option<PathBuf>) -> Self {
        let path = dir.map(|d| d.join("sessions.json"));
        let file = path.as_deref().map(read).unwrap_or_default();
        let had_live = !file.live.is_empty();
        let offer = merge(file.offer, file.live);
        let inner = Inner {
            offer: offer.into_iter().enumerate().map(|(i, s)| (i as u64 + 1, s)).collect(),
            live: Vec::new(),
            frozen: false,
        };
        let saved = Self { path, inner: Mutex::new(inner) };
        if had_live {
            saved.write(&saved.lock());
        }
        saved
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, inner: &Inner) {
        let Some(path) = &self.path else { return };
        let file = SavedFile { live: inner.live.clone(), offer: inner.offer.iter().map(|(_, s)| s.clone()).collect() };
        if let Err(e) = write(path, &file) {
            tracing::warn!("cannot save the session list: {e}");
        }
    }

    /// Writes the live list if it changed. The snapshot runs under the lock, so it never follows a freeze
    pub fn save_live(&self, snapshot: impl FnOnce() -> Vec<SavedSession>) {
        self.save_locked(&mut self.lock(), snapshot);
    }

    /// Saves the live list a last time and stops all later saves
    pub fn freeze(&self, snapshot: impl FnOnce() -> Vec<SavedSession>) {
        let mut inner = self.lock();
        self.save_locked(&mut inner, snapshot);
        inner.frozen = true;
    }

    fn save_locked(&self, inner: &mut Inner, snapshot: impl FnOnce() -> Vec<SavedSession>) {
        if self.path.is_none() || inner.frozen {
            return;
        }
        let now = snapshot();
        if inner.live != now {
            inner.live = now;
            self.write(inner);
        }
    }

    pub fn list(&self, config: &Config) -> Vec<SavedInfo> {
        self.lock().offer.iter().map(|(id, s)| s.info(*id, config)).collect()
    }

    /// Starts the picked entries with `start`; `ids` empty means all that can restart
    /// The lock stays taken, so the file never shows a session in both lists or in neither
    pub fn restore(
        &self,
        ids: &[u64],
        mut start: impl FnMut(&SavedSession) -> anyhow::Result<()>,
        snapshot: impl FnOnce() -> Vec<SavedSession>,
    ) -> Vec<String> {
        let mut inner = self.lock();
        let mut failed = Vec::new();
        inner.offer.retain(|(id, s)| {
            if s.devvm || !(ids.is_empty() || ids.contains(id)) {
                return true;
            }
            match start(s) {
                Ok(()) => false,
                Err(e) => {
                    failed.push(format!("{}: {e}", s.name));
                    true
                }
            }
        });
        if !inner.frozen {
            inner.live = snapshot();
        }
        self.write(&inner);
        failed
    }

    pub fn dismiss(&self) {
        let mut inner = self.lock();
        inner.offer.clear();
        self.write(&inner);
    }
}

/// The new entries come after the old ones; equal entries show once and only the newest stay
fn merge(old: Vec<SavedSession>, new: Vec<SavedSession>) -> Vec<SavedSession> {
    let mut out: Vec<SavedSession> = Vec::new();
    for s in old.into_iter().chain(new) {
        out.retain(|o| *o != s);
        out.push(s);
    }
    let extra = out.len().saturating_sub(MAX_OFFER);
    out.drain(..extra);
    out
}

/// A missing or broken file gives empty lists
fn read(path: &Path) -> SavedFile {
    fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Writes to a temporary file and renames it, so a reader never sees half a file
pub fn write(path: &Path, file: &SavedFile) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let data = serde_json::to_vec_pretty(file).map_err(std::io::Error::other)?;
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("roboport-saved-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn sample(name: &str) -> SavedSession {
        SavedSession {
            name: name.into(),
            named: true,
            cwd: "/".into(),
            harness: Some("claude".into()),
            tabs: vec!["1".into()],
            devvm: false,
            branch: None,
            claude_session: None,
        }
    }

    fn names(s: &Saved) -> Vec<String> {
        s.list(&Config::default()).into_iter().map(|i| i.name).collect()
    }

    #[test]
    fn round_trip_with_private_mode() {
        let d = dir("rt");
        let saved = Saved::open(Some(d.clone()));
        saved.save_live(|| vec![sample("a")]);
        let file = d.join("sessions.json");
        assert_eq!(read(&file).live, vec![sample("a")]);
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!d.join("sessions.tmp").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_without_the_conversation_id_still_reads() {
        let d = dir("old");
        fs::create_dir_all(&d).unwrap();
        let old = r#"{"live":[],"offer":[{"name":"a","named":true,"cwd":"/","harness":"claude","tabs":["1"],"devvm":false,"branch":null}]}"#;
        fs::write(d.join("sessions.json"), old).unwrap();
        let saved = Saved::open(Some(d.clone()));
        assert_eq!(names(&saved), ["a"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn broken_file_gives_empty_lists() {
        let d = dir("bad");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("sessions.json"), b"{ not json").unwrap();
        assert!(names(&Saved::open(Some(d.clone()))).is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn live_list_moves_to_the_offer() {
        let d = dir("offer");
        Saved::open(Some(d.clone())).save_live(|| vec![sample("a")]);
        let second = Saved::open(Some(d.clone()));
        assert_eq!(names(&second), ["a"]);
        assert!(read(&d.join("sessions.json")).live.is_empty());
        // Another start with an empty live list keeps the offer
        assert_eq!(names(&Saved::open(Some(d.clone()))), ["a"]);
        // A new live list adds to the offer
        Saved::open(Some(d.clone())).save_live(|| vec![sample("b")]);
        assert_eq!(names(&Saved::open(Some(d.clone()))), ["a", "b"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn no_save_after_a_freeze() {
        let d = dir("freeze");
        let saved = Saved::open(Some(d.clone()));
        saved.freeze(|| vec![sample("a")]);
        saved.save_live(|| panic!("a frozen list takes no snapshot"));
        assert_eq!(read(&d.join("sessions.json")).live, vec![sample("a")]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restore_moves_entries_to_the_live_list_in_one_write() {
        let d = dir("restore");
        write(&d.join("sessions.json"), &SavedFile { live: Vec::new(), offer: vec![sample("a"), sample("b")] })
            .unwrap();
        let saved = Saved::open(Some(d.clone()));
        let failed =
            saved.restore(&[], |s| if s.name == "b" { anyhow::bail!("no") } else { Ok(()) }, || vec![sample("a")]);
        assert_eq!(failed, ["b: no"]);
        assert_eq!(read(&d.join("sessions.json")), SavedFile { live: vec![sample("a")], offer: vec![sample("b")] });
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn offer_drops_duplicates_and_old_entries() {
        let old: Vec<SavedSession> = (0..MAX_OFFER).map(|i| sample(&i.to_string())).collect();
        let out = merge(old, vec![sample("0"), sample("new")]);
        assert_eq!(out.len(), MAX_OFFER);
        assert_eq!(out[out.len() - 2..], [sample("0"), sample("new")]);
        assert_eq!(out[0], sample("2"));
    }
}
