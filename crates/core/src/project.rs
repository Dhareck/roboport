use std::path::{Path, PathBuf};

/// Root of the git repo that contains `dir`
pub fn git_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// A project is a git repo, named after its root directory
pub fn project_name(dir: &Path) -> Option<String> {
    git_root(dir)?.file_name().map(|n| n.to_string_lossy().into_owned())
}
