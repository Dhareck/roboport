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
    buf: Vec<u8>,
}

pub struct GuestWriter {
    inner: OwnedWriteHalf,
}

/// Opens a stream to a guest vsock port. Cloud Hypervisor handshake: "CONNECT <port>\n" -> "OK <port>\n"
pub async fn dial(socket: &Path, port: u32) -> Result<BufReader<UnixStream>> {
    let mut stream = BufReader::new(UnixStream::connect(socket).await?);
    stream.get_mut().write_all(format!("CONNECT {port}\n").as_bytes()).await?;
    let mut line = String::new();
    // A guest that never answers must not hold the stream for ever
    tokio::time::timeout(Duration::from_secs(15), stream.read_line(&mut line))
        .await
        .map_err(|_| anyhow::anyhow!("vsock handshake timeout"))??;
    if !line.starts_with("OK ") {
        bail!("vsock handshake failed: {line:?}");
    }
    Ok(stream)
}

async fn connect_once(socket: &Path) -> Result<(GuestReader, GuestWriter)> {
    let stream = dial(socket, GUEST_PORT).await?;
    // The BufReader may hold bytes after the handshake line, so keep it on the read side
    let buffered = stream.buffer().to_vec();
    let (r, w) = stream.into_inner().into_split();
    let mut dec = FrameDecoder::new();
    dec.push(&buffered);
    Ok((GuestReader { inner: BufReader::new(r), dec, buf: vec![0u8; 64 * 1024] }, GuestWriter { inner: w }))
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
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

impl GuestReader {
    /// None when the guest closed the link
    pub async fn recv(&mut self) -> Result<Option<GuestToHost>> {
        loop {
            if let Some(msg) = self.dec.next_msg()? {
                return Ok(Some(msg));
            }
            let n = self.inner.read(&mut self.buf).await?;
            if n == 0 {
                return Ok(None);
            }
            self.dec.push(&self.buf[..n]);
        }
    }
}

impl GuestWriter {
    pub async fn send(&mut self, msg: &HostToGuest) -> Result<()> {
        self.inner.write_all(&encode(msg)).await?;
        Ok(())
    }
}
