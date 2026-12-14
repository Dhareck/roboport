//! Reads the host clipboard for ctrl+v in DevVM panes, which have no clipboard of their own

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const MAX: usize = 10 * 1024 * 1024;

pub enum Clip {
    Text(String),
    Png(Vec<u8>),
}

/// Text or a PNG from the clipboard, or None if the clipboard is empty or no tool is available
pub fn read() -> Option<Clip> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let (types, png, text): (&[&str], &[&str], &[&str]) = if wayland {
        (
            &["wl-paste", "--list-types"],
            &["wl-paste", "--no-newline", "--type", "image/png"],
            &["wl-paste", "--no-newline"],
        )
    } else {
        (
            &["xclip", "-selection", "clipboard", "-t", "TARGETS", "-o"],
            &["xclip", "-selection", "clipboard", "-t", "image/png", "-o"],
            &["xclip", "-selection", "clipboard", "-o"],
        )
    };
    let types = String::from_utf8(run(types)?).ok()?;
    let has = |t: &str| types.lines().any(|l| l.trim() == t);
    if has("image/png") {
        return run(png).filter(|b| !b.is_empty()).map(Clip::Png);
    }
    let texty = types.lines().any(|l| {
        let l = l.trim();
        l.starts_with("text/") || l == "UTF8_STRING" || l == "STRING" || l == "TEXT"
    });
    if !texty {
        return None;
    }
    let s = String::from_utf8_lossy(&run(text)?).into_owned();
    (!s.is_empty()).then_some(Clip::Text(s))
}

/// Output of a clipboard tool, with a time and size limit so a stuck tool cannot freeze the IDE
fn run(argv: &[&str]) -> Option<Vec<u8>> {
    let mut child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = (&mut out).take(MAX as u64 + 1).read_to_end(&mut buf);
        let _ = tx.send(r.map(|_| buf));
    });
    let res = rx.recv_timeout(Duration::from_secs(2));
    let _ = child.kill();
    let _ = child.wait();
    match res {
        Ok(Ok(buf)) if buf.len() <= MAX => Some(buf),
        _ => None,
    }
}
