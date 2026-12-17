//! The local runner process: a private Unix socket, one owner

use std::fs::{self, File, OpenOptions, Permissions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use roboport_core::config::Config;
use roboport_core::paths;
use roboport_proto::Profile;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};

use crate::state::Runner;

/// Create the runtime dir as 0700 and refuse one that someone else can use
pub fn secure_runtime_dir() -> Result<()> {
    let dir = paths::runtime_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != paths::uid() {
        bail!("{} is not a directory owned by you", dir.display());
    }
    fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
    Ok(())
}

/// Held for the life of the process so only one runner uses the socket
fn take_lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    // SAFETY: valid open fd, flock does not take ownership
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        bail!("another runner is already running");
    }
    Ok(file)
}

fn bind(path: &Path) -> Result<UnixListener> {
    // We hold the lock, so an existing socket file is stale
    let _ = fs::remove_file(path);
    // SAFETY: umask only changes the mode mask of this process
    let old = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(path);
    unsafe { libc::umask(old) };
    let listener = listener.with_context(|| format!("bind {}", path.display()))?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub fn run(config: Config) -> Result<()> {
    secure_runtime_dir()?;
    let _lock = take_lock(&paths::lock_path())?;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        let sock = paths::socket_path();
        let listener = bind(&sock)?;
        tracing::info!("runner listening on {}", sock.display());
        let runner = Runner::with_store(config, paths::state_dir());
        {
            let r = runner.clone();
            tokio::task::spawn_blocking(move || r.cleanup_stale_vms()).await?;
        }
        {
            // A program that starts in silence changes no output, so poll the foreground programs
            let r = runner.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    tick.tick().await;
                    r.poll_foreground();
                    r.refresh_reviews();
                    r.archive_tick();
                    // The save waits for fsync, which must not block a runtime thread
                    let r = r.clone();
                    let _ = tokio::task::spawn_blocking(move || r.save_if_changed()).await;
                }
            });
        }
        let mut shutdown = runner.shutdown_signal();
        let mut term = signal(SignalKind::terminate())?;
        let mut int = signal(SignalKind::interrupt())?;
        let mut hup = signal(SignalKind::hangup())?;
        let me = paths::uid();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, _) = match accepted {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::warn!("accept: {e}");
                            continue;
                        }
                    };
                    match stream.peer_cred() {
                        Ok(cred) if cred.uid() == me => {}
                        Ok(cred) => {
                            tracing::warn!("rejected connection from uid {}", cred.uid());
                            continue;
                        }
                        Err(e) => {
                            tracing::warn!("no peer credentials: {e}");
                            continue;
                        }
                    }
                    let runner = Arc::clone(&runner);
                    tokio::spawn(async move {
                        let (rd, wr) = stream.into_split();
                        if let Err(e) = crate::server::serve(runner, rd, wr, Profile::Owner).await {
                            tracing::debug!("connection closed: {e}");
                        }
                    });
                }
                _ = hup.recv() => {}
                _ = term.recv() => break,
                _ = int.recv() => break,
                _ = shutdown.changed() => break,
            }
        }
        runner.shutdown();
        let _ = fs::remove_file(&sock);
        tracing::info!("runner stopped");
        Ok(())
    })
}
