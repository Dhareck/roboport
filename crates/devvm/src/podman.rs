//! Small wrappers around the podman CLI

use std::process::Stdio;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub fn cmd() -> Command {
    let mut c = Command::new("podman");
    c.stdin(Stdio::null()).kill_on_drop(true);
    c
}

/// Image ID, or None when podman does not have the image
pub async fn image_id(image: &str) -> Result<Option<String>> {
    let out = cmd()
        .args(["image", "inspect", "--format", "{{.Id}}", image])
        .output()
        .await
        .context("run podman (is it installed?)")?;
    Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

/// Runs podman, sends each output line to `log`, keeps the tail for the error
pub async fn run(args: &[&str], log: &(dyn Fn(&str) + Sync)) -> Result<String> {
    let mut child = cmd()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run podman (is it installed?)")?;
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut err = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut tail: Vec<String> = Vec::new();
    let mut stdout = String::new();
    let (mut out_done, mut err_done) = (false, false);
    while !(out_done && err_done) {
        tokio::select! {
            l = out.next_line(), if !out_done => match l? {
                Some(l) => { log(&l); stdout.push_str(&l); stdout.push('\n'); push_tail(&mut tail, l) }
                None => out_done = true,
            },
            l = err.next_line(), if !err_done => match l? {
                Some(l) => { log(&l); push_tail(&mut tail, l) }
                None => err_done = true,
            },
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        bail!("podman {} failed:\n{}", args.first().unwrap_or(&""), tail.join("\n"));
    }
    Ok(stdout)
}

fn push_tail(tail: &mut Vec<String>, line: String) {
    if tail.len() == 20 {
        tail.remove(0);
    }
    tail.push(line);
}
