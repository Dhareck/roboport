//! One DevVM: a podman container that runs Cloud Hypervisor, plus the link to its guest agent

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use roboport_core::config::DevVm;
use roboport_core::secrets;
use roboport_proto::Size;
use roboport_proto::guest::{Exec, GuestToHost, HostToGuest, ProcId};
use tokio::sync::{mpsc, oneshot};

use crate::github::{self, GithubAuth, Mitm};
use crate::guest::GuestWriter;
use crate::proxy::{self, Policy};
use crate::repo::{self, RepoSetup};
use crate::{guest, image, podman, sync};

/// Label that marks containers of one runner, for cleanup after a crash
pub const LABEL: &str = "roboport.runner";
pub const GUEST_HOME: &str = "/home/agent";
/// Proc ids of runner-internal commands; pane ids stay below this
const HIDDEN: u64 = 1 << 63;
const CHUNK: usize = 4 * 1024 * 1024;
/// Most bytes of the output of one internal command, and of one file read. A guest can send more than it says
const MAX_RUN_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_READ: usize = 512 * 1024 * 1024;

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
    /// A request from `roboport-agent`, still undecoded
    Agent {
        id: u64,
        data: Vec<u8>,
    },
    /// The VM did not start or stopped; no more events follow
    Stopped(String),
}

type RunReply = oneshot::Sender<Result<(i32, Vec<u8>)>>;
type ReadReply = oneshot::Sender<Result<Vec<u8>>>;

enum Cmd {
    Msg(HostToGuest),
    Run { argv: Vec<String>, cwd: String, reply: RunReply },
    Read { path: String, reply: ReadReply },
    Write { path: String, data: Vec<u8> },
}

#[derive(Default)]
struct Pending {
    runs: HashMap<u64, (RunReply, Vec<u8>)>,
    reads: HashMap<u64, (ReadReply, Vec<u8>)>,
}

pub struct VmHandle {
    pub name: String,
    /// Working directory for programs: the repo, else the agent home
    pub workdir: String,
    pub repo: Option<RepoSetup>,
    dir: PathBuf,
    tx: mpsc::UnboundedSender<Cmd>,
}

pub struct StartSpec {
    pub config: DevVm,
    /// Private directory for this VM: disk, vsock socket, logs
    pub dir: PathBuf,
    pub name: String,
    pub runner_label: String,
    /// Project repo to copy into the VM before programs start
    pub repo: Option<RepoSetup>,
    /// Extra files for the agent home (config sync)
    pub files: Vec<(String, Vec<u8>)>,
}

/// Environment of programs in a DevVM
pub fn guest_env() -> Vec<(String, String)> {
    let proxy = format!("http://127.0.0.1:{}", roboport_proto::guest::PROXY_PORT);
    [
        ("HOME", GUEST_HOME),
        ("USER", "agent"),
        ("LOGNAME", "agent"),
        ("SHELL", "/bin/sh"),
        ("PATH", "/home/agent/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
        ("LANG", "C.UTF-8"),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("http_proxy", &proxy),
        ("https_proxy", &proxy),
        ("HTTP_PROXY", &proxy),
        ("HTTPS_PROXY", &proxy),
        ("no_proxy", "localhost,127.0.0.1"),
        ("NO_PROXY", "localhost,127.0.0.1"),
        // Claude Code on musl, and no traffic that the allowlist blocks anyway
        ("USE_BUILTIN_RIPGREP", "0"),
        ("DISABLE_AUTOUPDATER", "1"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("ROBOPORT_AGENT_SOCKET", roboport_proto::agent::AGENT_SOCKET),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .chain(host_timezone().map(|tz| ("TZ".to_string(), tz)))
    .collect()
}

/// The time zone name of the host, like `Europe/Rome`, so the VM shows local times
fn host_timezone() -> Option<String> {
    let tz = std::env::var("TZ").ok().filter(|t| !t.is_empty()).or_else(|| {
        let link = std::fs::read_link("/etc/localtime").ok()?;
        let s = link.to_string_lossy();
        s.split_once("zoneinfo/").map(|(_, zone)| zone.to_owned())
    })?;
    let tz = tz.trim_start_matches(':');
    // Only a plain zone name goes into the VM
    tz.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c)).then(|| tz.to_owned())
}

fn workdir_of(spec: &StartSpec) -> String {
    spec.repo.as_ref().map(|r| r.guest_dir()).unwrap_or_else(|| GUEST_HOME.into())
}

/// git uses the fake token for github.com; the proxy swaps it
const GIT_CREDENTIALS: &str = r#"[credential "https://github.com"]
	helper =
	helper = "!f() { test \"$1\" = get && echo username=x-access-token && echo password=$GH_TOKEN; }; f"
"#;

/// System CAs plus the per-VM CA of the token swap
const TRUST_SCRIPT: &str = r#"set -e
d=$HOME/.config/roboport
for f in /etc/ssl/certs/ca-certificates.crt /etc/pki/tls/certs/ca-bundle.crt /etc/ssl/cert.pem; do
  if [ -f "$f" ]; then cat "$f" "$d/ca.pem" > "$d/ca-bundle.pem"; exit 0; fi
done
echo "no system CA bundle found" >&2; exit 1
"#;

/// Starts the VM in the background. Messages sent before it is ready wait in a queue
pub fn start(spec: StartSpec, events: mpsc::UnboundedSender<VmEvent>) -> Arc<VmHandle> {
    let (tx, rx) = mpsc::unbounded_channel();
    let workdir = workdir_of(&spec);
    let handle =
        Arc::new(VmHandle { name: spec.name.clone(), workdir, repo: spec.repo.clone(), dir: spec.dir.clone(), tx });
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
        // The guest reports freed pages, so the host gets the RAM back
        "--balloon",
        "size=0,free_page_reporting=on",
        "--vsock",
        "cid=3,socket=/w/vsock.sock",
        "--serial",
        "file=/w/console.log",
        "--console",
        "off",
    ];
    Ok(args.iter().map(|s| s.to_string()).collect())
}

type SecretEnv = Vec<(String, String)>;

/// (env var, value) for each set secret, plus notes about missing ones
fn load_secret_env(map: &BTreeMap<String, String>) -> Result<(SecretEnv, Vec<String>)> {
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

struct Link {
    writer: GuestWriter,
    pending: Arc<Mutex<Pending>>,
    next: u64,
}

impl Link {
    async fn send(&mut self, msg: &HostToGuest) -> Result<()> {
        self.writer.send(msg).await
    }

    async fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let mut first = true;
        for chunk in data.chunks(CHUNK).chain(data.is_empty().then_some(&[][..])) {
            self.send(&HostToGuest::WriteFile { path: path.into(), data: chunk.to_vec(), append: !first }).await?;
            first = false;
        }
        Ok(())
    }

    fn hidden_id(&mut self) -> u64 {
        self.next += 1;
        HIDDEN | self.next
    }

    async fn start_run(&mut self, argv: Vec<String>, cwd: String, reply: RunReply) -> Result<()> {
        let id = self.hidden_id();
        self.pending.lock().unwrap().runs.insert(id, (reply, Vec::new()));
        let size = Size::new(200, 50);
        self.send(&HostToGuest::Exec(Exec { id, argv, env: guest_env(), cwd, size })).await
    }

    async fn start_read(&mut self, path: String, reply: ReadReply) -> Result<()> {
        let id = self.hidden_id();
        self.pending.lock().unwrap().reads.insert(id, (reply, Vec::new()));
        self.send(&HostToGuest::ReadFile { id, path }).await
    }

    /// Runs a command to the end; for setup steps
    async fn run(&mut self, argv: Vec<String>) -> Result<(i32, Vec<u8>)> {
        let (tx, rx) = oneshot::channel();
        self.start_run(argv, GUEST_HOME.into(), tx).await?;
        rx.await.map_err(|_| anyhow!("the VM stopped"))?
    }
}

async fn run(
    spec: StartSpec,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
    events: &mpsc::UnboundedSender<VmEvent>,
) -> Result<()> {
    let mut policy = Policy::new(&spec.config.network)?;
    let log_ev = events.clone();
    let log = move |l: &str| {
        let _ = log_ev.send(VmEvent::Log(l.to_string()));
    };
    std::fs::create_dir_all(&spec.dir)?;
    std::fs::set_permissions(&spec.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    // Slow host work runs while the VM starts
    let (secret_map, gh_name) = (spec.config.secret_env.clone(), spec.config.github_secret.clone());
    let secrets = tokio::task::spawn_blocking(move || -> Result<_> {
        let (env, notes) = load_secret_env(&secret_map)?;
        let gh = if gh_name.is_empty() { None } else { secrets::get(&gh_name)? };
        Ok((env, notes, gh))
    });
    let repo_prep = spec.repo.clone().map(|r| {
        let dir = spec.dir.clone();
        tokio::spawn(async move { repo::prepare(&r, &dir).await })
    });
    let sync_files = {
        let (list, workdir) = (spec.config.sync.clone(), workdir_of(&spec));
        tokio::task::spawn_blocking(move || -> Result<_> {
            let home = std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")?;
            let mut list = list;
            list.extend(sync::statusline_files(&home));
            let (mut files, skipped) = sync::collect(&list, &home);
            files.push(sync::claude_state(&home, &workdir)?);
            Ok((files, skipped))
        })
    };
    let base = image::ensure_rootfs(&spec.config, &log).await?;
    {
        // The copy is instant on btrfs and xfs, and slow on other file systems
        let dest = spec.dir.join("rootfs.img");
        tokio::task::spawn_blocking(move || image::session_disk(&base, &dest)).await??;
    }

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
        st = child.wait() => Err(anyhow!("the VM exited at start ({:?}), see {}", st.ok(), spec.dir.join("vmm.log").display())),
    };
    let (mut reader, writer, _version) = connected?;
    let (mut secret_env, notes, gh_token) = secrets.await??;
    notes.iter().for_each(|n| log(n));
    let mut gh_files = Vec::new();
    if let Some(real) = gh_token {
        let repos = spec.repo.as_ref().and_then(|r| r.origin.as_deref()).and_then(github::repo_of_url);
        let mitm = Mitm::new(GithubAuth {
            real_token: real.trim().to_string(),
            fake_token: github::fake_token(),
            repos: repos.iter().cloned().collect(),
        })?;
        let fake = mitm.fake_token().to_string();
        for var in ["GH_TOKEN", "GITHUB_TOKEN"] {
            secret_env.push((var.into(), fake.clone()));
        }
        for var in ["SSL_CERT_FILE", "GIT_SSL_CAINFO", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE"] {
            secret_env.push((var.into(), format!("{GUEST_HOME}/.config/roboport/ca-bundle.pem")));
        }
        secret_env.push(("NODE_EXTRA_CA_CERTS".into(), format!("{GUEST_HOME}/.config/roboport/ca.pem")));
        gh_files.push((format!("{GUEST_HOME}/.config/roboport/ca.pem"), mitm.ca_pem().as_bytes().to_vec()));
        gh_files.push((format!("{GUEST_HOME}/.config/git/config"), GIT_CREDENTIALS.as_bytes().to_vec()));
        log(&format!(
            "GitHub token: the VM has a fake one; pushes allowed to {}",
            repos.unwrap_or_else(|| "no repo (no GitHub origin)".into())
        ));
        policy.github = Some(Arc::new(mitm));
    }
    let policy = Arc::new(policy);
    // A guest can open any number of streams, and each one holds file descriptors of the runner
    let proxy_slots = Arc::new(tokio::sync::Semaphore::new(proxy::MAX_CONNECTIONS));
    let pending: Arc<Mutex<Pending>> = Arc::default();

    let proxy_log: proxy::Logger = {
        let ev = events.clone();
        Arc::new(move |e| {
            let _ = ev.send(VmEvent::Proxy(e));
        })
    };
    let reader_task = {
        let (events, pending, socket) = (events.clone(), Arc::clone(&pending), socket.clone());
        tokio::spawn(async move {
            while let Ok(Some(msg)) = reader.recv().await {
                let ev = match msg {
                    GuestToHost::Ready { .. } => continue,
                    GuestToHost::Output { id, data } if id & HIDDEN != 0 => {
                        let mut p = pending.lock().unwrap();
                        if let Some((_, out)) = p.runs.get_mut(&id) {
                            out.extend_from_slice(&data);
                            if out.len() > MAX_RUN_OUTPUT
                                && let Some((reply, _)) = p.runs.remove(&id)
                            {
                                let _ = reply.send(Err(anyhow!("the VM sent too much output")));
                            }
                        }
                        continue;
                    }
                    GuestToHost::Exited { id, code } if id & HIDDEN != 0 => {
                        if let Some((reply, out)) = pending.lock().unwrap().runs.remove(&id) {
                            let _ = reply.send(Ok((code, out)));
                        }
                        continue;
                    }
                    GuestToHost::FileData { id, data, last, error } => {
                        let mut p = pending.lock().unwrap();
                        if let Some(err) = error {
                            if let Some((reply, _)) = p.reads.remove(&id) {
                                let _ = reply.send(Err(anyhow!(err)));
                            }
                        } else if let Some((_, buf)) = p.reads.get_mut(&id) {
                            if buf.len() + data.len() > MAX_READ {
                                if let Some((reply, _)) = p.reads.remove(&id) {
                                    let _ = reply.send(Err(anyhow!("the file in the VM is too large")));
                                }
                            } else {
                                buf.extend_from_slice(&data);
                                if last && let Some((reply, buf)) = p.reads.remove(&id) {
                                    let _ = reply.send(Ok(buf));
                                }
                            }
                        }
                        continue;
                    }
                    GuestToHost::Output { id, data } => VmEvent::Output { id, data },
                    GuestToHost::Exited { id, code } => VmEvent::Exited { id, code },
                    GuestToHost::Error { id, msg } => VmEvent::Error { id, msg },
                    GuestToHost::Agent { id, data } => VmEvent::Agent { id, data },
                    GuestToHost::ProxyOpen { id } => {
                        let Ok(slot) = Arc::clone(&proxy_slots).try_acquire_owned() else { continue };
                        let (socket, policy, log) = (socket.clone(), Arc::clone(&policy), Arc::clone(&proxy_log));
                        tokio::spawn(async move {
                            let _slot = slot;
                            let _ = proxy::pickup(&socket, id, &policy, &log).await;
                        });
                        continue;
                    }
                };
                if events.send(ev).is_err() {
                    break;
                }
            }
            // The link is gone: waiting runs and reads get "the VM stopped"
            let mut p = pending.lock().unwrap();
            p.runs.clear();
            p.reads.clear();
        })
    };

    let mut link = Link { writer, pending: Arc::clone(&pending), next: 0 };
    let setup = async {
        let (synced, skipped) = sync_files.await??;
        if !skipped.is_empty() {
            log(&format!("not copied into the VM: {}", skipped.join(", ")));
        }
        for (path, data) in spec.files.iter().chain(&synced).chain(&gh_files) {
            link.write_file(path, data).await?;
        }
        if !gh_files.is_empty() {
            let (code, out) = link.run(vec!["/bin/sh".into(), "-c".into(), TRUST_SCRIPT.into()]).await?;
            if code != 0 {
                bail!("CA setup failed: {}", String::from_utf8_lossy(&out).trim());
            }
        }
        if let Some(prep) = repo_prep {
            let prep = prep.await??;
            log(&format!("copying the repo into the VM ({} KiB)", prep.bundle_size / 1024));
            for (path, data) in &prep.files {
                link.write_file(path, data).await?;
            }
            let (code, out) = link.run(vec!["/bin/sh".into(), "-c".into(), prep.script]).await?;
            if code != 0 {
                for line in String::from_utf8_lossy(&out).lines().take(10) {
                    log(line);
                }
                bail!("repo setup in the VM failed ({code})");
            }
            out.split(|b| *b == b'\n').filter(|l| l.starts_with(b"roboport:")).for_each(|l| {
                log(String::from_utf8_lossy(&l[9..]).trim());
            });
        }
        anyhow::Ok(())
    };
    if let Err(e) = setup.await {
        log(&format!("{e:#}"));
    }
    let _ = events.send(VmEvent::Ready);

    let mut reader_task = reader_task;
    let mut reader_done = false;
    let mut exited = None;
    loop {
        // A VM that dies while nothing is sent must still end the session
        let cmd = tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(cmd) => cmd,
                None => break,
            },
            _ = &mut reader_task => {
                reader_done = true;
                break;
            }
            st = child.wait() => {
                exited = Some(st);
                break;
            }
        };
        let res = match cmd {
            Cmd::Msg(mut msg) => {
                // Secrets live only in the memory of the runner and of the guest programs
                if let HostToGuest::Exec(e) = &mut msg {
                    e.env.extend(secret_env.iter().cloned());
                }
                let shutdown = matches!(msg, HostToGuest::Shutdown);
                let r = link.send(&msg).await;
                if shutdown {
                    break;
                }
                r
            }
            Cmd::Run { argv, cwd, reply } => link.start_run(argv, cwd, reply).await,
            Cmd::Read { path, reply } => link.start_read(path, reply).await,
            Cmd::Write { path, data } => link.write_file(&path, &data).await,
        };
        if res.is_err() {
            break;
        }
    }
    if !reader_done {
        let _ = tokio::time::timeout(Duration::from_secs(5), reader_task).await;
    }
    if let Some(st) = exited {
        bail!("the VM exited ({:?}), see {}", st.ok(), spec.dir.join("vmm.log").display());
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    Ok(())
}

impl VmHandle {
    fn msg(&self, m: HostToGuest) {
        let _ = self.tx.send(Cmd::Msg(m));
    }

    pub fn exec(&self, id: ProcId, argv: Vec<String>, env: Vec<(String, String)>, cwd: String, size: Size) {
        self.msg(HostToGuest::Exec(Exec { id, argv, env, cwd, size }));
    }

    pub fn input(&self, id: ProcId, data: Vec<u8>) {
        self.msg(HostToGuest::Input { id, data });
    }

    pub fn resize(&self, id: ProcId, size: Size) {
        self.msg(HostToGuest::Resize { id, size });
    }

    pub fn kill(&self, id: ProcId) {
        self.msg(HostToGuest::Kill { id });
    }

    /// Answer to `VmEvent::Agent`
    pub fn agent_reply(&self, id: u64, data: Vec<u8>) {
        self.msg(HostToGuest::AgentReply { id, data });
    }

    /// Runs a command in the VM as the agent and returns (exit code, output)
    pub async fn run(&self, argv: Vec<String>, cwd: &str) -> Result<(i32, Vec<u8>)> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Cmd::Run { argv, cwd: cwd.into(), reply }).map_err(|_| anyhow!("the VM stopped"))?;
        rx.await.map_err(|_| anyhow!("the VM stopped"))?
    }

    pub async fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Cmd::Read { path: path.into(), reply }).map_err(|_| anyhow!("the VM stopped"))?;
        rx.await.map_err(|_| anyhow!("the VM stopped"))?
    }

    /// Writes a file in the agent home; later messages reach the VM after the file
    pub fn write_file(&self, path: &str, data: Vec<u8>) {
        let _ = self.tx.send(Cmd::Write { path: path.into(), data });
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Powers off the VM, removes its container and its directory. Blocks
    pub fn stop(&self) {
        self.msg(HostToGuest::Shutdown);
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
