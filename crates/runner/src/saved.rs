//! The list of sessions that a runner writes to disk, so that a later runner can offer to restore it

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
}

/// Where the lists live: `sessions.json` is the live list, `lost.json` is the offer
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn live(&self) -> PathBuf {
        self.dir.join("sessions.json")
    }

    fn lost(&self) -> PathBuf {
        self.dir.join("lost.json")
    }

    pub fn save_live(&self, list: &[SavedSession]) -> std::io::Result<()> {
        write(&self.live(), list)
    }

    pub fn save_offer(&self, list: &[SavedSession]) -> std::io::Result<()> {
        write(&self.lost(), list)
    }

    /// Moves the live list of the last runner into the offer and returns the offer
    pub fn take_offer(&self) -> Vec<SavedSession> {
        let mut offer = read(&self.lost());
        let live = read(&self.live());
        if !live.is_empty() {
            offer.extend(live);
            if self.save_offer(&offer).is_err() {
                tracing::warn!("cannot write {}", self.lost().display());
            }
            let _ = self.save_live(&[]);
        }
        offer
    }
}

/// A missing or broken file gives an empty list
fn read(path: &Path) -> Vec<SavedSession> {
    fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Writes to a temporary file and renames it, so a reader never sees half a file
fn write(path: &Path, list: &[SavedSession]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let data = serde_json::to_vec_pretty(list).map_err(std::io::Error::other)?;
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
        }
    }

    #[test]
    fn round_trip_with_private_mode() {
        let d = dir("rt");
        let store = Store::new(d.clone());
        store.save_live(&[sample("a")]).unwrap();
        assert_eq!(read(&store.live()), vec![sample("a")]);
        let mode = fs::metadata(store.live()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!d.join("sessions.tmp").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn broken_file_gives_empty_list() {
        let d = dir("bad");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("sessions.json"), b"{ not json").unwrap();
        assert!(Store::new(d.clone()).take_offer().is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn live_list_moves_to_the_offer() {
        let d = dir("offer");
        let store = Store::new(d.clone());
        store.save_live(&[sample("a")]).unwrap();
        assert_eq!(store.take_offer(), vec![sample("a")]);
        assert!(read(&store.live()).is_empty());
        // Another start with an empty live list keeps the offer
        assert_eq!(Store::new(d.clone()).take_offer(), vec![sample("a")]);
        // A new live list adds to the offer
        store.save_live(&[sample("b")]).unwrap();
        assert_eq!(store.take_offer(), vec![sample("a"), sample("b")]);
        fs::remove_dir_all(&d).unwrap();
    }
}
