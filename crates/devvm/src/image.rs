//! VM root filesystem: built once per (base image, setup, guest agent), then copied per session

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use roboport_core::config::DevVm;
use sha2::{Digest, Sha256};

use crate::podman;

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
    fn take(path: &Path) -> Result<Self> {
        let f = File::create(path)?;
        // SAFETY: flock on an fd we own; blocks until another build ends
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self { _file: f })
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
        return Ok(disk);
    }
    let _lock = Lock::take(&dir.join(format!("{key}.lock")))?;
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
    res.map(|_| disk)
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
    let tag = format!("localhost/roboport-rootfs:{key}");
    let w = work.to_str().context("non UTF-8 path")?;
    podman::run(&["build", "-t", &tag, "-f", &format!("{w}/Containerfile"), w], log).await?;

    let cid = podman::run(&["create", &tag, "/sbin/roboport-guest"], &|_| {}).await?.trim().to_string();
    let export = podman::run(&["export", "-o", &format!("{w}/rootfs.tar"), &cid], log).await;
    podman::run(&["rm", &cid], &|_| {}).await?;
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
