//! The list of threads that a runner writes to disk, so that a later runner can offer to restore it

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use roboport_core::config::Config;
use roboport_proto::{ArchiveInfo, SavedInfo};
use serde::{Deserialize, Serialize};

/// The offer keeps the newest entries only, so a list that nobody answers cannot grow without end
pub const MAX_OFFER: usize = 20;
/// The archive keeps the newest records only
pub const MAX_ARCHIVE: usize = 200;
/// Limits of the last screen in a record
pub const MAX_SCREEN_ROWS: usize = 100;
pub const MAX_SCREEN_COLS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedThread {
    pub name: String,
    /// The user gave the name
    pub named: bool,
    pub cwd: PathBuf,
    pub harness: Option<String>,
    /// Tab names; the first tab runs the harness or the shell
    pub tabs: Vec<String>,
    /// A DevVM thread cannot restart, only its branch is left
    pub devvm: bool,
    pub branch: Option<String>,
    /// Conversation id from the hooks of any harness (the name is from the time of Claude only); None when no hook reported one
    #[serde(default)]
    pub claude_session: Option<String>,
}

impl SavedThread {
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

/// A thread that roboport stopped after it was done
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveRecord {
    /// Stays the same for the life of the record; `archive restore` takes it
    pub id: u64,
    /// roboport 1.2 and older wrote `session`
    #[serde(alias = "session")]
    pub thread: SavedThread,
    /// Unix seconds
    pub archived_at: u64,
    pub done_recap: Option<String>,
    /// Text rows, so the user can see where the thread stopped. A VM could write this text,
    /// so the runner cleans it before it comes here
    pub last_screen: Vec<String>,
}

impl ArchiveRecord {
    pub fn info(&self, config: &Config, with_screen: bool) -> ArchiveInfo {
        let h = self.thread.harness.as_ref().and_then(|h| config.harness.get(h));
        ArchiveInfo {
            id: self.id,
            name: self.thread.name.clone(),
            cwd: self.thread.cwd.clone(),
            harness: self.thread.harness.clone(),
            devvm: self.thread.devvm,
            branch: self.thread.branch.clone(),
            archived_at: self.archived_at,
            conversation: self.thread.claude_session.is_some() && h.is_some_and(|h| !h.resume_args.is_empty()),
            resumes: h.is_some_and(|h| !h.continue_args.is_empty()),
            done_recap: self.done_recap.clone(),
            last_screen: if with_screen { self.last_screen.clone() } else { Vec::new() },
        }
    }
}

/// Cuts the screen to the limits: the last rows, no blank rows at the end, short lines
pub fn trim_screen(rows: Vec<String>) -> Vec<String> {
    let end = rows.iter().rposition(|r| !r.trim().is_empty()).map_or(0, |i| i + 1);
    let start = end.saturating_sub(MAX_SCREEN_ROWS);
    rows[start..end]
        .iter()
        .map(|r| roboport_proto::text::clean_text(r.as_bytes()).text.chars().take(MAX_SCREEN_COLS).collect())
        .collect()
}

/// Both lists are in one file, so each change of the two lists is one atomic write
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    /// The threads of the running runner
    pub live: Vec<SavedThread>,
    /// The threads of earlier runners that the user can start again
    pub offer: Vec<SavedThread>,
    /// Threads that roboport stopped after they were done
    #[serde(default)]
    pub archive: Vec<ArchiveRecord>,
}

struct Inner {
    /// With ids for clients
    offer: Vec<(u64, SavedThread)>,
    /// The live list in the file
    live: Vec<SavedThread>,
    archive: Vec<ArchiveRecord>,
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
        let path = dir.map(|d| {
            let path = d.join("threads.json");
            migrate(&d.join("sessions.json"), &path);
            path
        });
        let file = path.as_deref().map(read).unwrap_or_default();
        let had_live = !file.live.is_empty();
        let offer = merge(file.offer, file.live);
        let inner = Inner {
            offer: offer.into_iter().enumerate().map(|(i, s)| (i as u64 + 1, s)).collect(),
            live: Vec::new(),
            archive: file.archive,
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

    fn try_write(&self, inner: &Inner) -> std::io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let file = SavedFile {
            live: inner.live.clone(),
            offer: inner.offer.iter().map(|(_, s)| s.clone()).collect(),
            archive: inner.archive.clone(),
        };
        write(path, &file)
    }

    fn write(&self, inner: &Inner) {
        if let Err(e) = self.try_write(inner) {
            tracing::warn!("cannot save the thread list: {e}");
        }
    }

    /// Writes the live list if it changed. The snapshot runs under the lock, so it never follows a freeze
    pub fn save_live(&self, snapshot: impl FnOnce() -> Vec<SavedThread>) {
        self.save_locked(&mut self.lock(), snapshot);
    }

    /// Saves the live list a last time and stops all later saves
    pub fn freeze(&self, snapshot: impl FnOnce() -> Vec<SavedThread>) {
        let mut inner = self.lock();
        self.save_locked(&mut inner, snapshot);
        inner.frozen = true;
    }

    fn save_locked(&self, inner: &mut Inner, snapshot: impl FnOnce() -> Vec<SavedThread>) {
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
    /// The lock stays taken, so the file never shows a thread in both lists or in neither
    pub fn restore(
        &self,
        ids: &[u64],
        mut start: impl FnMut(&SavedThread) -> anyhow::Result<()>,
        snapshot: impl FnOnce() -> Vec<SavedThread>,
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

    /// Adds a record and writes the file. An error means that nothing was kept: the caller must not stop the thread
    pub fn add_archive(
        &self,
        thread: SavedThread,
        done_recap: Option<String>,
        last_screen: Vec<String>,
        now: u64,
    ) -> std::io::Result<u64> {
        let mut inner = self.lock();
        let id = inner.archive.iter().map(|r| r.id).max().unwrap_or(0) + 1;
        inner.archive.push(ArchiveRecord { id, thread, archived_at: now, done_recap, last_screen });
        let extra = inner.archive.len().saturating_sub(MAX_ARCHIVE);
        let dropped: Vec<ArchiveRecord> = inner.archive.drain(..extra).collect();
        if let Err(e) = self.try_write(&inner) {
            inner.archive.retain(|r| r.id != id);
            // Put the records that the cap removed back
            for (i, r) in dropped.into_iter().enumerate() {
                inner.archive.insert(i, r);
            }
            return Err(e);
        }
        Ok(id)
    }

    /// The records, newest last; the screens only when `with_screen`
    pub fn archive_list(&self, config: &Config, with_screen: bool) -> Vec<ArchiveInfo> {
        self.lock().archive.iter().map(|r| r.info(config, with_screen)).collect()
    }

    pub fn archive_get(&self, id: u64) -> Option<ArchiveRecord> {
        self.lock().archive.iter().find(|r| r.id == id).cloned()
    }

    /// Starts the thread of a record. The record goes only after `start` succeeded, and the live list
    /// is saved in the same write, so the file never shows a thread in both places or in neither
    pub fn restore_archive<T>(
        &self,
        id: u64,
        start: impl FnOnce(&ArchiveRecord) -> anyhow::Result<T>,
        snapshot: impl FnOnce() -> Vec<SavedThread>,
    ) -> anyhow::Result<T> {
        let mut inner = self.lock();
        let rec = inner
            .archive
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no archive record {id}"))?;
        let out = start(&rec)?;
        inner.archive.retain(|r| r.id != id);
        if !inner.frozen {
            inner.live = snapshot();
        }
        self.write(&inner);
        Ok(out)
    }

    /// True when a record was removed
    pub fn remove_archive(&self, id: u64) -> bool {
        let mut inner = self.lock();
        let before = inner.archive.len();
        inner.archive.retain(|r| r.id != id);
        let removed = inner.archive.len() != before;
        if removed {
            self.write(&inner);
        }
        removed
    }

    pub fn dismiss(&self) {
        let mut inner = self.lock();
        inner.offer.clear();
        self.write(&inner);
    }
}

/// The new entries come after the old ones; equal entries show once and only the newest stay
fn merge(old: Vec<SavedThread>, new: Vec<SavedThread>) -> Vec<SavedThread> {
    let mut out: Vec<SavedThread> = Vec::new();
    for s in old.into_iter().chain(new) {
        out.retain(|o| *o != s);
        out.push(s);
    }
    let extra = out.len().saturating_sub(MAX_OFFER);
    out.drain(..extra);
    out
}

/// roboport 1.2 and older wrote the same file as `sessions.json`
fn migrate(old: &Path, new: &Path) {
    if !new.exists() && old.exists() {
        match fs::rename(old, new) {
            Ok(()) => tracing::info!("moved {} to {}", old.display(), new.display()),
            Err(e) => tracing::warn!("cannot move {} to {}: {e}", old.display(), new.display()),
        }
    }
}

/// A missing file gives empty lists. A broken file gives empty lists too, but it is kept as
/// `threads.json.broken`, because the next save would replace it and lose the archive
fn read(path: &Path) -> SavedFile {
    let Ok(bytes) = fs::read(path) else { return SavedFile::default() };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        let kept = path.with_extension("json.broken");
        tracing::warn!("cannot read {}: {e}; the file is kept as {}", path.display(), kept.display());
        let _ = fs::rename(path, kept);
        SavedFile::default()
    })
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

    fn sample(name: &str) -> SavedThread {
        SavedThread {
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
        let file = d.join("threads.json");
        assert_eq!(read(&file).live, vec![sample("a")]);
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!d.join("threads.tmp").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_without_the_conversation_id_still_reads() {
        let d = dir("old");
        fs::create_dir_all(&d).unwrap();
        let old = r#"{"live":[],"offer":[{"name":"a","named":true,"cwd":"/","harness":"claude","tabs":["1"],"devvm":false,"branch":null}]}"#;
        fs::write(d.join("threads.json"), old).unwrap();
        let saved = Saved::open(Some(d.clone()));
        assert_eq!(names(&saved), ["a"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_of_roboport_1_2_moves_to_the_new_name() {
        let d = dir("v12");
        fs::create_dir_all(&d).unwrap();
        let t = r#"{"name":"a","named":true,"cwd":"/","harness":"claude","tabs":["1"],"devvm":false,"branch":null}"#;
        let old = format!(
            r#"{{"live":[],"offer":[{t}],"archive":[{{"id":4,"session":{t},"archived_at":9,"done_recap":null,"last_screen":[]}}]}}"#
        );
        fs::write(d.join("sessions.json"), old).unwrap();
        let saved = Saved::open(Some(d.clone()));
        assert_eq!(names(&saved), ["a"]);
        let file = read(&d.join("threads.json"));
        assert_eq!((file.archive.len(), file.archive[0].id), (1, 4));
        assert!(!d.join("sessions.json").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn broken_file_gives_empty_lists() {
        let d = dir("bad");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("threads.json"), b"{ not json").unwrap();
        assert!(names(&Saved::open(Some(d.clone()))).is_empty());
        // The broken bytes stay for the user
        assert_eq!(fs::read(d.join("threads.json.broken")).unwrap(), b"{ not json");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn live_list_moves_to_the_offer() {
        let d = dir("offer");
        Saved::open(Some(d.clone())).save_live(|| vec![sample("a")]);
        let second = Saved::open(Some(d.clone()));
        assert_eq!(names(&second), ["a"]);
        assert!(read(&d.join("threads.json")).live.is_empty());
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
        assert_eq!(read(&d.join("threads.json")).live, vec![sample("a")]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restore_moves_entries_to_the_live_list_in_one_write() {
        let d = dir("restore");
        write(&d.join("threads.json"), &SavedFile { offer: vec![sample("a"), sample("b")], ..Default::default() })
            .unwrap();
        let saved = Saved::open(Some(d.clone()));
        let failed =
            saved.restore(&[], |s| if s.name == "b" { anyhow::bail!("no") } else { Ok(()) }, || vec![sample("a")]);
        assert_eq!(failed, ["b: no"]);
        assert_eq!(
            read(&d.join("threads.json")),
            SavedFile { live: vec![sample("a")], offer: vec![sample("b")], ..Default::default() }
        );
        fs::remove_dir_all(&d).unwrap();
    }

    fn add(saved: &Saved, name: &str) -> u64 {
        saved.add_archive(sample(name), None, vec!["x".into()], 100).unwrap()
    }

    fn archived(s: &Saved) -> Vec<(u64, String)> {
        s.archive_list(&Config::default(), false).into_iter().map(|a| (a.id, a.name)).collect()
    }

    #[test]
    fn archive_records_keep_their_ids_and_survive_a_restart() {
        let d = dir("arch");
        let saved = Saved::open(Some(d.clone()));
        assert_eq!((add(&saved, "a"), add(&saved, "b"), add(&saved, "c")), (1, 2, 3));
        assert!(saved.remove_archive(1));
        assert!(!saved.remove_archive(1));
        // The ids of the other records stay the same
        assert_eq!(archived(&saved), [(2, "b".into()), (3, "c".into())]);
        let again = Saved::open(Some(d.clone()));
        assert_eq!(archived(&again), [(2, "b".into()), (3, "c".into())]);
        let mode = fs::metadata(d.join("threads.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_archive_keeps_the_newest_records_only() {
        let saved = Saved::open(None);
        for i in 0..MAX_ARCHIVE + 3 {
            add(&saved, &i.to_string());
        }
        let list = archived(&saved);
        assert_eq!(list.len(), MAX_ARCHIVE);
        assert_eq!(list[0].1, "3");
        assert_eq!(list.last().unwrap().1, (MAX_ARCHIVE + 2).to_string());
    }

    #[test]
    fn a_failed_write_keeps_no_record() {
        let d = dir("nowrite");
        fs::create_dir_all(&d).unwrap();
        // The state folder cannot be made: its parent is a file
        let blocker = d.join("file");
        fs::write(&blocker, b"x").unwrap();
        let saved = Saved::open(Some(blocker.join("sub")));
        assert!(saved.add_archive(sample("a"), None, vec![], 1).is_err());
        assert!(archived(&saved).is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_restore_removes_the_record_only_after_the_start_worked() {
        let d = dir("arch-restore");
        let saved = Saved::open(Some(d.clone()));
        let id = add(&saved, "a");
        let r: anyhow::Result<()> = saved.restore_archive(id, |_| anyhow::bail!("no"), || vec![sample("a")]);
        assert!(r.unwrap_err().to_string().contains("no"));
        assert_eq!(archived(&saved).len(), 1);
        assert!(read(&d.join("threads.json")).live.is_empty());
        let n = saved.restore_archive(id, |r| Ok(r.thread.name.clone()), || vec![sample("a")]).unwrap();
        assert_eq!(n, "a");
        // One write: the record is gone and the thread is in the live list
        let file = read(&d.join("threads.json"));
        assert_eq!((file.archive.len(), file.live), (0, vec![sample("a")]));
        assert!(saved.restore_archive(id, |_| Ok(()), Vec::new).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_list_has_no_screens_and_the_record_has() {
        let saved = Saved::open(None);
        let id = add(&saved, "a");
        assert!(saved.archive_list(&Config::default(), false)[0].last_screen.is_empty());
        assert_eq!(saved.archive_get(id).unwrap().info(&Config::default(), true).last_screen, ["x"]);
    }

    #[test]
    fn the_screen_is_cut_and_clean() {
        let mut rows: Vec<String> = (0..150).map(|i| format!("row {i}")).collect();
        rows.extend(["".into(), "  ".into()]);
        let out = trim_screen(rows);
        assert_eq!((out.len(), out[0].as_str(), out.last().unwrap().as_str()), (MAX_SCREEN_ROWS, "row 50", "row 149"));
        let long = trim_screen(vec!["a\u{1b}]0;x\u{7}".to_owned() + &"b".repeat(500)]);
        assert_eq!(long[0].chars().count(), MAX_SCREEN_COLS);
        assert!(long[0].chars().all(|c| !c.is_control()));
        assert!(trim_screen(vec!["".into()]).is_empty());
    }

    #[test]
    fn offer_drops_duplicates_and_old_entries() {
        let old: Vec<SavedThread> = (0..MAX_OFFER).map(|i| sample(&i.to_string())).collect();
        let out = merge(old, vec![sample("0"), sample("new")]);
        assert_eq!(out.len(), MAX_OFFER);
        assert_eq!(out[out.len() - 2..], [sample("0"), sample("new")]);
        assert_eq!(out[0], sample("2"));
    }
}
