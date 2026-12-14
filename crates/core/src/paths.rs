use std::path::PathBuf;

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    env_dir("HOME").unwrap_or_else(|| PathBuf::from("/"))
}

pub fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail
    unsafe { libc::getuid() }
}

/// Private per-user directory for the socket, mode 0700
pub fn runtime_dir() -> PathBuf {
    // Separate runners for tests, without moving the runtime dir of podman
    if let Some(d) = env_dir("ROBOPORT_RUNTIME_DIR") {
        return d;
    }
    match env_dir("XDG_RUNTIME_DIR") {
        Some(d) => d.join("roboport"),
        None => std::env::temp_dir().join(format!("roboport-{}", uid())),
    }
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("runner.sock")
}

pub fn lock_path() -> PathBuf {
    runtime_dir().join("runner.lock")
}

pub fn config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join("roboport")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn state_dir() -> PathBuf {
    env_dir("XDG_STATE_HOME").unwrap_or_else(|| home().join(".local/state")).join("roboport")
}

pub fn data_dir() -> PathBuf {
    env_dir("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share")).join("roboport")
}
