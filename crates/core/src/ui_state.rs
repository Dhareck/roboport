//! IDE settings that the mouse changes, kept between runs

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub sidebar_width: Option<u16>,
    pub sidebar_visible: Option<bool>,
    /// Project of the thread that the IDE showed last; `roboport project` falls back to it
    pub last_project: Option<String>,
}

fn path() -> std::path::PathBuf {
    paths::state_dir().join("ui.toml")
}

impl UiState {
    /// The saved state; a missing or bad file gives the defaults
    pub fn load() -> Self {
        std::fs::read_to_string(path()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        save_to(&path(), self)
    }
}

/// Private like the other state files. The rename replaces an older file with its mode too
fn save_to(p: &Path, state: &UiState) -> std::io::Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(toml::to_string(state).unwrap_or_default().as_bytes())?;
    std::fs::rename(&tmp, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bad_text() {
        let s = UiState { sidebar_width: Some(40), sidebar_visible: Some(false), last_project: Some("web".into()) };
        let text = toml::to_string(&s).unwrap();
        assert_eq!(toml::from_str::<UiState>(&text).unwrap(), s);
        assert!(toml::from_str::<UiState>("sidebar_width = \"wide\"").is_err());
        assert_eq!(toml::from_str::<UiState>("").unwrap(), UiState::default());
    }

    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("roboport-ui-state-{}", std::process::id()));
        let p = d.join("ui.toml");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_to(&p, &UiState { sidebar_width: Some(30), ..Default::default() }).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(mode, 0o600);
        assert!(text.contains("sidebar_width = 30"));
    }
}
