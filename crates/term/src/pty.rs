use std::io::{Read, Write};
use std::path::Path;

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
    pub writer: Box<dyn Write + Send>,
    pub child: Box<dyn Child + Send + Sync>,
}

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
    let writer = pair.master.take_writer().context("pty writer")?;
    Ok((Pty { master: pair.master, writer, child }, reader))
}

impl Pty {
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
