//! VM root filesystem: built once per (base image, setup, guest agent), then copied per session

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use roboport_core::config::DevVm;
use sha2::{Digest, Sha256};

use crate::podman;

/// Podman image that a build makes before it exports the root filesystem
const TAG: &str = "localhost/roboport-rootfs";

/// Bump when the build steps change
const FORMAT: u32 = 2;

const CREATE_USER: &str = r#"set -eu
if id agent >/dev/null 2>&1; then exit 0; fi
if getent passwd 1000 >/dev/null; then echo "uid 1000 is taken in the base image" >&2; exit 1; fi
if command -v useradd >/dev/null; then useradd -m -u 1000 -U -s /bin/sh agent
else adduser -D -u 1000 -s /bin/sh agent; fi
"#;

pub fn cache_dir() -> PathBuf {
    roboport_core::paths::data_dir().join("images")
}

struct Lock {
    _file: File,
}

impl Lock {
    /// Waits for the lock on a blocking thread: another build can hold it for minutes
    async fn take(path: PathBuf) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::take_blocking(&path)).await?
    }

    fn take_blocking(path: &Path) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        loop {
            let f = File::create(path)?;
            // SAFETY: flock on an fd we own; blocks until another build ends
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            // The builder removes the file when it ends, so the lock may be on a file that is gone.
            // Then another runner can lock a new file of the same name, so try again
            if std::fs::metadata(path).is_ok_and(|m| m.ino() == f.metadata().map_or(0, |m| m.ino())) {
                return Ok(Self { _file: f });
            }
        }
    }
}

/// Returns the cached base disk, and builds it first when needed
pub async fn ensure_rootfs(cfg: &DevVm, log: &(dyn Fn(&str) + Sync)) -> Result<PathBuf> {
    let base_id = match podman::image_id(&cfg.base_image).await? {
        Some(id) => id,
        None => {
            log(&format!("pulling {}", cfg.base_image));
            podman::run(&["pull", &cfg.base_image], log).await?;
            podman::image_id(&cfg.base_image).await?.context("base image missing after pull")?
        }
    };
    let Some(guest_id) = podman::image_id(&cfg.guest_image).await? else {
        bail!("image {} is missing: run devvm/build-images.sh", cfg.guest_image);
    };
    let mut h = Sha256::new();
    for part in [FORMAT.to_string(), base_id, guest_id.clone(), cfg.setup.clone(), cfg.disk_gb.to_string()] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let key: String = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();

    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;
    let disk = dir.join(&key).join("rootfs.img");
    if disk.exists() {
        mark_used(&dir, &key);
        prune(&dir, &key, log).await;
        return Ok(disk);
    }
    let _lock = Lock::take(dir.join(format!("{key}.lock"))).await?;
    if disk.exists() {
        return Ok(disk);
    }
    log(&format!("building VM image {key} from {}", cfg.base_image));
    let work = dir.join(format!("{key}.build"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let res = build(cfg, &key, &work, &guest_id, log).await;
    if res.is_ok() {
        std::fs::create_dir_all(disk.parent().unwrap())?;
        std::fs::rename(work.join("rootfs.img"), &disk)?;
        std::fs::set_permissions(&disk, std::os::unix::fs::PermissionsExt::from_mode(0o444))?;
    }
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_file(dir.join(format!("{key}.lock")));
    if res.is_ok() {
        mark_used(&dir, &key);
        prune(&dir, &key, log).await;
    }
    res.map(|_| disk)
}

fn is_key(name: &str) -> bool {
    name.len() == 24 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A disk used in this time is kept: a VM start can still copy it, or another runner with another config uses it
const KEEP_USED: Duration = Duration::from_secs(24 * 3600);

fn mark_used(dir: &Path, key: &str) {
    let _ = std::fs::write(dir.join(key).join("used"), b"");
}

fn recently_used(key_dir: &Path) -> bool {
    let stamp = std::fs::metadata(key_dir.join("used")).or_else(|_| std::fs::metadata(key_dir));
    stamp.and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age < KEEP_USED))
}

/// Removes the disks of older builds. Sessions have their own copies, so this is safe while VMs run
async fn prune(dir: &Path, keep: &str, log: &(dyn Fn(&str) + Sync)) {
    // Deleting a disk takes a while, so it runs on a blocking thread
    let (d, k) = (dir.to_path_buf(), keep.to_owned());
    let removed = tokio::task::spawn_blocking(move || remove_old(&d, &k)).await.unwrap_or_default();
    for name in removed {
        log(&format!("removed old VM image {name}"));
        // Builds before this version kept their podman image
        let _ = podman::run(&["rmi", "--ignore", &format!("{TAG}:{name}")], &|_| {}).await;
    }
}

fn remove_old(dir: &Path, keep: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut removed = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // A lock file means a build of that key is still running
        if name == keep || !is_key(&name) || dir.join(format!("{name}.lock")).exists() || recently_used(&e.path()) {
            continue;
        }
        if std::fs::remove_dir_all(e.path()).is_ok() {
            removed.push(name);
        }
    }
    removed
}

async fn build(cfg: &DevVm, key: &str, work: &Path, guest_id: &str, log: &(dyn Fn(&str) + Sync)) -> Result<()> {
    std::fs::write(work.join("create-user.sh"), CREATE_USER)?;
    std::fs::write(work.join("setup.sh"), &cfg.setup)?;
    std::fs::write(
        work.join("Containerfile"),
        format!(
            "FROM {base}\n\
             COPY create-user.sh setup.sh /tmp/roboport/\n\
             RUN sh /tmp/roboport/create-user.sh && sh -eu /tmp/roboport/setup.sh && rm -rf /tmp/roboport\n\
             COPY --from={guest_id} /roboport-guest /sbin/roboport-guest\n\
             COPY --from={guest_id} /roboport-agent /usr/local/bin/roboport-agent\n",
            base = cfg.base_image,
        ),
    )?;
    let tag = format!("{TAG}:{key}");
    let w = work.to_str().context("non UTF-8 path")?;
    podman::run(&["build", "-t", &tag, "-f", &format!("{w}/Containerfile"), w], log).await?;

    let cid = podman::run(&["create", &tag, "/sbin/roboport-guest"], &|_| {}).await?.trim().to_string();
    let export = podman::run(&["export", "-o", &format!("{w}/rootfs.tar"), &cid], log).await;
    podman::run(&["rm", &cid], &|_| {}).await?;
    // The disk is made from the tar, so the podman image is not needed after the export
    let _ = podman::run(&["rmi", "--ignore", &tag], &|_| {}).await;
    export?;

    log("making the ext4 disk");
    let script = format!(
        "set -e; mkdir /r; tar -xpf /w/rootfs.tar -C /r; rm /w/rootfs.tar; \
         mkfs.ext4 -q -L roboport -d /r /w/rootfs.img {}G",
        cfg.disk_gb
    );
    podman::run(
        &["run", "--rm", "--network=none", "-v", &format!("{w}:/w:Z"), &cfg.vmm_image, "sh", "-c", &script],
        log,
    )
    .await?;
    Ok(())
}

/// Per-session copy of the base disk; instant on btrfs and xfs
pub fn session_disk(base: &Path, dest: &Path) -> Result<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let st =
        std::process::Command::new("cp").args(["--reflink=auto", "--sparse=always"]).arg(base).arg(dest).status()?;
    if !st.success() {
        bail!("copy of the VM disk failed");
    }
    std::fs::set_permissions(dest, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn prune_keeps_current_and_running_builds() {
        let dir = std::env::temp_dir().join(format!("roboport-prune-test-{}", std::process::id()));
        let (keep, old, building, recent) = (
            "aaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbb",
            "cccccccccccccccccccccccc",
            "dddddddddddddddddddddddd",
        );
        for d in [keep, old, building, recent, "other"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            mark_used(&dir, d);
        }
        let stale = std::time::SystemTime::now() - 2 * KEEP_USED;
        for d in [old, building] {
            std::fs::File::options().write(true).open(dir.join(d).join("used")).unwrap().set_modified(stale).unwrap();
        }
        std::fs::write(dir.join(format!("{building}.lock")), "").unwrap();
        prune(&dir, keep, &|_| {}).await;
        assert!(dir.join(keep).exists());
        assert!(!dir.join(old).exists());
        assert!(dir.join(building).exists());
        assert!(dir.join(recent).exists());
        assert!(dir.join("other").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
