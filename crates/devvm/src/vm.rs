//! One DevVM: a podman container that runs Cloud Hypervisor, plus the link to its guest agent

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use std::collections::BTreeMap;

use roboport_core::config::DevVm;
use roboport_core::secrets;
use roboport_proto::Size;
use roboport_proto::guest::{Exec, GuestToHost, HostToGuest, ProcId};
use tokio::sync::mpsc;

use crate::proxy::{self, Policy};
use crate::{guest, image, podman};

/// Label that marks containers of one runner, for cleanup after a crash
pub const LABEL: &str = "roboport.runner";

#[derive(Debug)]
pub enum VmEvent {
    /// Progress text while the VM starts
    Log(String),
    Ready,
    Output {
        id: ProcId,
        data: Vec<u8>,
    },
    Exited {
        id: ProcId,
        code: i32,
    },
    Error {
        id: Option<ProcId>,
        msg: String,
    },
    Proxy(proxy::Event),
    /// The VM did not start or stopped; no more events follow
    Stopped(String),
}

pub struct VmHandle {
    pub name: String,
    dir: PathBuf,
    tx: mpsc::UnboundedSender<HostToGuest>,
}

pub struct StartSpec {
    pub config: DevVm,
    /// Private directory for this VM: disk, vsock socket, logs
    pub dir: PathBuf,
    pub name: String,
    pub runner_label: String,
}

/// Starts the VM in the background. Messages sent before it is ready wait in a queue
pub fn start(spec: StartSpec, events: mpsc::UnboundedSender<VmEvent>) -> Arc<VmHandle> {
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = Arc::new(VmHandle { name: spec.name.clone(), dir: spec.dir.clone(), tx });
    tokio::spawn(async move {
        let why = match run(spec, rx, &events).await {
            Ok(()) => "the VM stopped".to_string(),
            Err(e) => format!("{e:#}"),
        };
        let _ = events.send(VmEvent::Stopped(why));
    });
    handle
}

fn vmm_args(spec: &StartSpec) -> Result<Vec<String>> {
    let c = &spec.config;
    let dir = spec.dir.to_str().context("non UTF-8 path")?;
    let args = [
        "run",
        "--rm",
        "--name",
        &spec.name,
        "--label",
        &format!("{LABEL}={}", spec.runner_label),
        "--network=none",
        "--device=/dev/kvm",
        "--cap-drop=all",
        "--security-opt=no-new-privileges",
        "--read-only",
        "--pids-limit=256",
        "-v",
        &format!("{dir}:/w:Z"),
        &c.vmm_image,
        "cloud-hypervisor",
        "--kernel",
        "/opt/roboport/bzImage",
        "--disk",
        "path=/w/rootfs.img,image_type=raw",
        "--cmdline",
        "console=ttyS0 root=/dev/vda rw init=/sbin/roboport-guest quiet",
        "--cpus",
        &format!("boot={}", c.cpus.max(1)),
        "--memory",
        &format!("size={}M", c.memory_mb.max(256)),
        "--vsock",
        "cid=3,socket=/w/vsock.sock",
        "--serial",
        "file=/w/console.log",
        "--console",
        "off",
    ];
    Ok(args.iter().map(|s| s.to_string()).collect())
}

async fn run(
    spec: StartSpec,
    mut rx: mpsc::UnboundedReceiver<HostToGuest>,
    events: &mpsc::UnboundedSender<VmEvent>,
) -> Result<()> {
    let policy = Arc::new(Policy::new(&spec.config.network)?);
    let log_ev = events.clone();
    let log = move |l: &str| {
        let _ = log_ev.send(VmEvent::Log(l.to_string()));
    };
    std::fs::create_dir_all(&spec.dir)?;
    std::fs::set_permissions(&spec.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    // Decrypting can take a second, so it runs while the VM starts
    let secret_map = spec.config.secret_env.clone();
    let secrets = tokio::task::spawn_blocking(move || load_secret_env(&secret_map));
    let base = image::ensure_rootfs(&spec.config, &log).await?;
    image::session_disk(&base, &spec.dir.join("rootfs.img"))?;

    log("booting the VM");
    let vmm_log = std::fs::File::create(spec.dir.join("vmm.log"))?;
    let mut child = podman::cmd()
        .args(vmm_args(&spec)?)
        .stdout(Stdio::from(vmm_log.try_clone()?))
        .stderr(Stdio::from(vmm_log))
        .kill_on_drop(false)
        .spawn()
        .context("start podman")?;

    let socket = spec.dir.join("vsock.sock");
    let connected = tokio::select! {
        r = guest::connect(&socket, Duration::from_secs(30)) => r,
        st = child.wait() => Err(anyhow::anyhow!("the VM exited at start ({:?}), see {}", st.ok(), spec.dir.join("vmm.log").display())),
    };
    let (mut reader, mut writer, _version) = connected?;
    let (secret_env, notes) = secrets.await??;
    notes.iter().for_each(|n| log(n));
    let _ = events.send(VmEvent::Ready);

    let writer_task = tokio::spawn(async move {
        while let Some(mut msg) = rx.recv().await {
            // Secrets live only in the memory of the runner and of the guest programs
            if let HostToGuest::Exec(e) = &mut msg {
                e.env.extend(secret_env.iter().cloned());
            }
            let shutdown = matches!(msg, HostToGuest::Shutdown);
            if writer.send(&msg).await.is_err() || shutdown {
                break;
            }
        }
    });
    let proxy_log: proxy::Logger = {
        let ev = events.clone();
        Arc::new(move |e| {
            let _ = ev.send(VmEvent::Proxy(e));
        })
    };
    while let Some(msg) = reader.recv().await? {
        let ev = match msg {
            GuestToHost::Ready { .. } => continue,
            GuestToHost::Output { id, data } => VmEvent::Output { id, data },
            GuestToHost::Exited { id, code } => VmEvent::Exited { id, code },
            GuestToHost::Error { id, msg } => VmEvent::Error { id, msg },
            GuestToHost::ProxyOpen { id } => {
                let (socket, policy, log) = (socket.clone(), Arc::clone(&policy), Arc::clone(&proxy_log));
                tokio::spawn(async move {
                    let _ = proxy::pickup(&socket, id, &policy, &log).await;
                });
                continue;
            }
        };
        if events.send(ev).is_err() {
            break;
        }
    }
    writer_task.abort();
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    Ok(())
}

/// (env var, value) for each set secret, plus notes about missing ones
fn load_secret_env(map: &BTreeMap<String, String>) -> Result<(Vec<(String, String)>, Vec<String>)> {
    let (mut env, mut notes) = (Vec::new(), Vec::new());
    for (var, name) in map {
        match secrets::get(name)? {
            Some(v) => env.push((var.clone(), v.trim().to_string())),
            None if name == "claude" => notes.push(
                "no Claude token: run `claude setup-token` on this machine, then `roboport secret set claude`".into(),
            ),
            None => notes.push(format!("secret '{name}' for {var} is not set")),
        }
    }
    Ok((env, notes))
}

impl VmHandle {
    pub fn exec(&self, id: ProcId, argv: Vec<String>, env: Vec<(String, String)>, cwd: String, size: Size) {
        let _ = self.tx.send(HostToGuest::Exec(Exec { id, argv, env, cwd, size }));
    }

    pub fn input(&self, id: ProcId, data: Vec<u8>) {
        let _ = self.tx.send(HostToGuest::Input { id, data });
    }

    pub fn resize(&self, id: ProcId, size: Size) {
        let _ = self.tx.send(HostToGuest::Resize { id, size });
    }

    pub fn kill(&self, id: ProcId) {
        let _ = self.tx.send(HostToGuest::Kill { id });
    }

    pub fn write_file(&self, path: String, data: Vec<u8>) {
        let _ = self.tx.send(HostToGuest::WriteFile { path, data });
    }

    /// Powers off the VM, removes its container and its directory. Blocks
    pub fn stop(&self) {
        let _ = self.tx.send(HostToGuest::Shutdown);
        let _ = std::process::Command::new("podman")
            .args(["rm", "-f", "-t", "2", &self.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        remove_dir(&self.dir);
    }
}

fn remove_dir(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// Removes VM containers and directories that a crashed runner left behind. Blocks
pub fn cleanup_stale(runner_label: &str, vms_dir: &Path) {
    let _ = std::process::Command::new("podman")
        .args(["rm", "-f", "-t", "0", "--filter", &format!("label={LABEL}={runner_label}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Ok(entries) = std::fs::read_dir(vms_dir) {
        for e in entries.flatten() {
            remove_dir(&e.path());
        }
    }
}
