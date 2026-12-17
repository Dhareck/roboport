use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use roboport_proto::Size;

pub struct SpawnSpec<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a [(String, String)],
    pub size: Size,
}

pub struct Pty {
    pub master: Box<dyn MasterPty + Send>,
    /// Input for the program; a thread writes it, so a full PTY never blocks the caller
    input: mpsc::Sender<Vec<u8>>,
    /// Bytes that wait for the writer thread
    queued: Arc<AtomicUsize>,
    pub child: Box<dyn Child + Send + Sync>,
}

/// Input that may wait for a program that does not read
const MAX_QUEUED: usize = 4 * 1024 * 1024;

/// Env vars from an outer multiplexer that would confuse programs in the pane
const STRIP_ENV: &[&str] = &["TMUX", "TMUX_PANE", "ZELLIJ", "ZELLIJ_SESSION_NAME", "STY"];

pub fn spawn(spec: SpawnSpec) -> Result<(Pty, Box<dyn Read + Send>)> {
    let (program, args) = spec.argv.split_first().context("empty command")?;
    let pair = native_pty_system()
        .openpty(PtySize { rows: spec.size.rows.max(1), cols: spec.size.cols.max(2), pixel_width: 0, pixel_height: 0 })
        .context("open pty")?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args);
    cmd.cwd(spec.cwd);
    for k in STRIP_ENV {
        cmd.env_remove(k);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    for (k, v) in spec.env {
        cmd.env(k, v);
    }
    let child = pair.slave.spawn_command(cmd).with_context(|| format!("spawn {program}"))?;
    drop(pair.slave);
    let reader = pair.master.try_clone_reader().context("pty reader")?;
    let mut writer = pair.master.take_writer().context("pty writer")?;
    let (input, rx) = mpsc::channel::<Vec<u8>>();
    let queued = Arc::new(AtomicUsize::new(0));
    let thread_queued = Arc::clone(&queued);
    std::thread::Builder::new()
        .name("pty-writer".into())
        .spawn(move || {
            for bytes in rx {
                let n = bytes.len();
                let failed = writer.write_all(&bytes).and_then(|_| writer.flush()).is_err();
                thread_queued.fetch_sub(n, Ordering::Relaxed);
                if failed {
                    break;
                }
            }
        })
        .context("spawn pty writer")?;
    Ok((Pty { master: pair.master, input, queued, child }, reader))
}

impl Pty {
    /// Queues bytes for the program. Does not block
    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        if self.queued.load(Ordering::Relaxed) > MAX_QUEUED {
            anyhow::bail!("the pane program does not read its input");
        }
        self.queued.fetch_add(bytes.len(), Ordering::Relaxed);
        self.input.send(bytes.to_vec()).ok().context("the pane program has closed its input")
    }

    /// Process group in the foreground of the PTY, when it is not the pane program itself
    pub fn foreground(&self) -> Option<i32> {
        let pgid = self.master.process_group_leader()?;
        (self.child.process_id() != Some(pgid as u32)).then_some(pgid)
    }

    pub fn resize(&self, size: Size) -> Result<()> {
        self.master
            .resize(PtySize { rows: size.rows.max(1), cols: size.cols.max(2), pixel_width: 0, pixel_height: 0 })
            .context("resize pty")
    }
}

/// Program name of a process, from /proc
pub fn command_name(pid: i32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(crate::sanitize(name.trim())).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_does_not_block_on_full_pty() {
        let argv = ["sleep".to_string(), "5".to_string()];
        let (mut pty, _reader) =
            spawn(SpawnSpec { argv: &argv, cwd: Path::new("/"), env: &[], size: Size::new(80, 24) }).unwrap();
        let start = std::time::Instant::now();
        // Far more than a PTY buffer holds, and the program never reads it
        pty.write(&vec![b'x'; 1024 * 1024]).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        let _ = pty.child.kill();
    }
}
