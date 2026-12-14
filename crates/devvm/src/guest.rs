//! Link to the guest agent through the Cloud Hypervisor vsock socket

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use roboport_proto::guest::{GUEST_PORT, GuestToHost, HostToGuest};
use roboport_proto::{FrameDecoder, encode};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub struct GuestReader {
    inner: BufReader<OwnedReadHalf>,
    dec: FrameDecoder,
}

pub struct GuestWriter {
    inner: OwnedWriteHalf,
}

/// Cloud Hypervisor handshake: "CONNECT <port>\n" -> "OK <port>\n"
async fn connect_once(socket: &Path) -> Result<(GuestReader, GuestWriter)> {
    let stream = UnixStream::connect(socket).await?;
    let (r, mut w) = stream.into_split();
    w.write_all(format!("CONNECT {GUEST_PORT}\n").as_bytes()).await?;
    let mut r = BufReader::new(r);
    let mut line = String::new();
    r.read_line(&mut line).await?;
    if !line.starts_with("OK ") {
        bail!("vsock handshake failed: {line:?}");
    }
    Ok((GuestReader { inner: r, dec: FrameDecoder::new() }, GuestWriter { inner: w }))
}

/// Retries until the guest agent listens, then waits for its Ready message
pub async fn connect(socket: &Path, timeout: Duration) -> Result<(GuestReader, GuestWriter, u32)> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match connect_once(socket).await {
            Ok((mut r, w)) => match r.recv().await? {
                Some(GuestToHost::Ready { version }) => return Ok((r, w, version)),
                other => bail!("expected Ready from guest, got {other:?}"),
            },
            Err(e) if tokio::time::Instant::now() >= deadline => {
                return Err(e).context("guest agent did not answer");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

impl GuestReader {
    /// None when the guest closed the link
    pub async fn recv(&mut self) -> Result<Option<GuestToHost>> {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if let Some(msg) = self.dec.next_msg()? {
                return Ok(Some(msg));
            }
            let n = self.inner.read(&mut buf).await?;
            if n == 0 {
                return Ok(None);
            }
            self.dec.push(&buf[..n]);
        }
    }
}

impl GuestWriter {
    pub async fn send(&mut self, msg: &HostToGuest) -> Result<()> {
        self.inner.write_all(&encode(msg)).await?;
        Ok(())
    }
}
