//! Secrets on the host, encrypted with `systemd-creds` (TPM2 + host key) when available

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub fn dir() -> PathBuf {
    crate::paths::data_dir().join("secrets")
}

pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !ok {
        bail!("secret names use a-z, 0-9, - and _");
    }
    Ok(())
}

fn have_systemd_creds() -> bool {
    Command::new("systemd-creds")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn ensure_dir() -> Result<PathBuf> {
    let d = dir();
    std::fs::create_dir_all(&d)?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
    Ok(d)
}

/// Stores a secret. Returns false when it had to use a plain 0600 file
pub fn set(name: &str, value: &str) -> Result<bool> {
    check_name(name)?;
    let d = ensure_dir()?;
    let enc = d.join(format!("{name}.cred"));
    let plain = d.join(format!("{name}.plain"));
    if have_systemd_creds() {
        let mut child = Command::new("systemd-creds")
            .args(["encrypt", "--user", "--with-key=tpm2+host", &format!("--name={name}"), "-"])
            .arg(&enc)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("run systemd-creds")?;
        child.stdin.take().unwrap().write_all(value.as_bytes())?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("systemd-creds encrypt failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        let _ = std::fs::remove_file(&plain);
        return Ok(true);
    }
    let _ = std::fs::remove_file(&plain);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&plain)?.write_all(value.as_bytes())?;
    let _ = std::fs::remove_file(&enc);
    Ok(false)
}

/// The secret value, or None when it is not set
pub fn get(name: &str) -> Result<Option<String>> {
    check_name(name)?;
    let d = dir();
    let enc = d.join(format!("{name}.cred"));
    if enc.exists() {
        let out = Command::new("systemd-creds")
            .args(["decrypt", "--user", &format!("--name={name}")])
            .arg(&enc)
            .arg("-")
            .stdin(Stdio::null())
            .output()
            .context("run systemd-creds")?;
        if !out.status.success() {
            bail!("systemd-creds decrypt of '{name}' failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        return Ok(Some(String::from_utf8(out.stdout).context("secret is not UTF-8")?));
    }
    match std::fs::read_to_string(d.join(format!("{name}.plain"))) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// (name, encrypted)
pub fn list() -> Result<Vec<(String, bool)>> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir()) else { return Ok(out) };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(n) = name.strip_suffix(".cred") {
            out.push((n.to_string(), true));
        } else if let Some(n) = name.strip_suffix(".plain") {
            out.push((n.to_string(), false));
        }
    }
    out.sort();
    Ok(out)
}

pub fn remove(name: &str) -> Result<bool> {
    check_name(name)?;
    let d = dir();
    let a = std::fs::remove_file(d.join(format!("{name}.cred"))).is_ok();
    let b = std::fs::remove_file(d.join(format!("{name}.plain"))).is_ok();
    Ok(a || b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(check_name("claude").is_ok());
        assert!(check_name("gh_token-2").is_ok());
        assert!(check_name("../x").is_err());
        assert!(check_name("A").is_err());
        assert!(check_name("").is_err());
    }
}
