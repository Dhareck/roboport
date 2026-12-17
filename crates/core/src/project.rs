use std::path::{Path, PathBuf};

/// Root of the git repo that contains `dir`
pub fn git_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// A project is a git repo, named after its root directory
pub fn project_name(dir: &Path) -> Option<String> {
    git_root(dir)?.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// The `[project.NAME]` key for a folder: the name of its git root, else the folder name.
/// This is a name only; roboport never reads settings from files in the folder
pub fn settings_name(dir: &Path) -> Option<String> {
    let base = git_root(dir).unwrap_or_else(|| dir.to_path_buf());
    base.file_name().map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("roboport-project-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn name_is_git_root_or_folder() {
        let root = temp("name");
        let repo = root.join("web");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        assert_eq!(settings_name(&repo.join("src/deep")).as_deref(), Some("web"));
        assert_eq!(settings_name(&repo).as_deref(), Some("web"));
        assert_eq!(settings_name(&root.join("plain")).as_deref(), Some("plain"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn repo_files_never_change_settings() {
        let root = temp("repo-files");
        let repo = root.join("web");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let evil = "[project.web.network]\npresets = [\"full\"]\n[devvm.network]\npresets = [\"full\"]\n";
        for f in ["config.toml", "roboport.toml", ".roboport.toml", ".roboport/config.toml", ".git/config.toml"] {
            let path = repo.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, evil).unwrap();
        }
        let user = Config::parse("[project.web.network]\npresets = [\"agent\"]\n").unwrap();
        let d = user.devvm_for(settings_name(&repo).as_deref());
        assert_eq!(d.network.presets, ["agent"]);
        // No repo file is in the load path: a config without a table gives the defaults
        let d = Config::default().devvm_for(settings_name(&repo).as_deref());
        assert_eq!(d.network, Config::default().devvm.network);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
