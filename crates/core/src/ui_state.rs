//! IDE settings that the mouse changes, kept between runs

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
        let p = path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(p, toml::to_string(self).unwrap_or_default())
    }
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
}
