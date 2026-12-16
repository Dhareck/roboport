//! Client side of the protocol, used by the CLI and the IDE

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use roboport_core::paths;
use roboport_proto::*;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;

pub struct ConnReader {
    rd: Box<dyn AsyncRead + Unpin + Send>,
    dec: FrameDecoder,
    buf: Vec<u8>,
}

pub struct ConnWriter {
    wr: Box<dyn AsyncWrite + Unpin + Send>,
}

/// The runner has another protocol version than this client
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolMismatch {
    /// None when the runner is too old to say
    pub runner_protocol: Option<u32>,
    pub runner_version: Option<String>,
    pub sessions: Option<u32>,
}

impl ProtocolMismatch {
    /// What is wrong and what it costs to replace the runner
    pub fn describe(&self) -> String {
        let versions = match (self.runner_protocol, &self.runner_version) {
            (Some(p), Some(v)) => format!("protocol {p}, roboport {v}; this roboport uses protocol {PROTOCOL_VERSION}"),
            _ => format!("this roboport uses protocol {PROTOCOL_VERSION}"),
        };
        let cost = match self.sessions {
            Some(1) => "Stopping it ends 1 session.".to_owned(),
            Some(n) => format!("Stopping it ends {n} sessions."),
            None => "Stopping it ends all its sessions.".to_owned(),
        };
        format!("The runner is from another roboport version ({versions}).\n{cost}")
    }
}

impl std::fmt::Display for ProtocolMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}\nRun: roboport runner stop", self.describe())
    }
}

impl std::error::Error for ProtocolMismatch {}

pub struct Connection {
    pub reader: ConnReader,
    pub writer: ConnWriter,
    pub profile: Profile,
}

impl ConnReader {
    /// None when the runner closed the connection
    pub async fn recv(&mut self) -> Result<Option<ServerMsg>> {
        loop {
            if let Some(msg) = self.dec.next_msg()? {
                return Ok(Some(msg));
            }
            let n = self.rd.read(&mut self.buf).await?;
            if n == 0 {
                return Ok(None);
            }
            self.dec.push(&self.buf[..n]);
        }
    }
}

impl ConnWriter {
    pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
        self.wr.write_all(&encode(msg)).await?;
        self.wr.flush().await?;
        Ok(())
    }
}

impl Connection {
    pub async fn from_stream<R, W>(rd: R, wr: W, client: &str) -> Result<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let mut reader = ConnReader { rd: Box::new(rd), dec: FrameDecoder::new(), buf: vec![0; 64 * 1024] };
        let mut writer = ConnWriter { wr: Box::new(wr) };
        writer.send(&ClientMsg::Hello { version: PROTOCOL_VERSION, client: client.into() }).await?;
        let unknown = ProtocolMismatch { runner_protocol: None, runner_version: None, sessions: None };
        // A runner of an older version can answer with bytes that decode as another message or not at all
        let profile = match reader.recv().await {
            Ok(Some(ServerMsg::Hello { version, runner_version, profile, sessions })) => {
                if version != PROTOCOL_VERSION {
                    return Err(ProtocolMismatch {
                        runner_protocol: Some(version),
                        runner_version: Some(runner_version),
                        sessions: Some(sessions),
                    }
                    .into());
                }
                profile
            }
            Ok(Some(ServerMsg::Error(e))) => bail!("runner refused the connection: {e}"),
            Ok(None) => bail!("runner closed the connection"),
            Ok(Some(_)) => return Err(unknown.into()),
            Err(e) if e.downcast_ref::<FrameError>().is_some() => return Err(unknown.into()),
            // An I/O error says nothing about the version, and a mismatch offers to stop the runner
            Err(e) => return Err(e.context("cannot read the answer of the runner")),
        };
        Ok(Self { reader, writer, profile })
    }

    pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
        self.writer.send(msg).await
    }

    pub async fn recv(&mut self) -> Result<Option<ServerMsg>> {
        self.reader.recv().await
    }

    /// Send a request and wait for its answer, skipping unrelated events
    pub async fn request<T>(&mut self, msg: &ClientMsg, mut pick: impl FnMut(ServerMsg) -> Option<T>) -> Result<T> {
        self.send(msg).await?;
        loop {
            match self.recv().await? {
                Some(ServerMsg::Error(e)) => bail!("{e}"),
                Some(m) => {
                    if let Some(v) = pick(m) {
                        return Ok(v);
                    }
                }
                None => bail!("runner closed the connection"),
            }
        }
    }
}

pub async fn try_connect_local() -> Option<UnixStream> {
    UnixStream::connect(paths::socket_path()).await.ok()
}

/// Start `exe runner start` detached from this terminal
pub fn spawn_daemon(exe: &Path) -> Result<()> {
    crate::daemon::secure_runtime_dir()?;
    let log_dir = paths::state_dir();
    std::fs::create_dir_all(&log_dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("runner.log"))
        .context("open runner log")?;
    let mut cmd = Command::new(exe);
    cmd.args(["runner", "start"]).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    // SAFETY: setsid is async-signal-safe and runs in the child before exec
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().context("start runner")?;
    Ok(())
}

/// Socket of the local runner, starting it when it is not running
async fn local_stream(exe: &Path) -> Result<UnixStream> {
    if let Some(s) = try_connect_local().await {
        return Ok(s);
    }
    spawn_daemon(exe)?;
    for _ in 0..1000 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        if let Some(s) = try_connect_local().await {
            return Ok(s);
        }
    }
    bail!("runner did not start, see {}", paths::state_dir().join("runner.log").display())
}

pub async fn connect_local(exe: &Path, client: &str) -> Result<Connection> {
    let (rd, wr) = local_stream(exe).await?.into_split();
    Connection::from_stream(rd, wr, client).await
}

/// Pipe stdin/stdout to the local runner. Used as the SSH forced command
pub async fn stdio_bridge(exe: &Path, profile: Option<Profile>) -> Result<()> {
    let stream = local_stream(exe).await?;
    let (mut rd, mut wr) = stream.into_split();
    // Sent before any client byte, so the remote side cannot raise it
    if let Some(p) = profile {
        wr.write_all(&encode(&ClientMsg::DeclareProfile(p))).await?;
    }
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    tokio::select! {
        r = tokio::io::copy(&mut stdin, &mut wr) => { r?; }
        r = tokio::io::copy(&mut rd, &mut stdout) => { r?; }
    }
    Ok(())
}
