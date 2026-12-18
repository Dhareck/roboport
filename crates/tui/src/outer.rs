//! Asks the real terminal for its colors, so panes can get honest answers to color queries

use std::io::Write;
use std::time::{Duration, Instant};

use roboport_proto::{OuterColors, Rgb};

/// Must run in raw mode, before anything else reads stdin
pub fn query() -> OuterColors {
    let mut q = String::from("\x1b]10;?\x1b\\\x1b]11;?\x1b\\");
    for i in 0..16 {
        q.push_str(&format!("\x1b]4;{i};?\x1b\\"));
    }
    // A 1 pixel image: a terminal with kitty images answers with OK
    q.push_str("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    // Primary device attributes: every terminal answers, so it marks the end
    q.push_str("\x1b[c");
    let mut out = std::io::stdout();
    if out.write_all(q.as_bytes()).and_then(|_| out.flush()).is_err() {
        return OuterColors::default();
    }
    let reply = read_until_da(Duration::from_millis(300));
    let mut colors = parse(&reply);
    if has_images(&reply) {
        colors.images = Some(cell_pixels());
    }
    colors
}

/// The terminal answered the image query with OK
pub fn has_images(reply: &str) -> bool {
    reply.contains("\x1b_Gi=31;OK")
}

/// Pixels of one cell. A terminal that does not say gets a common size
fn cell_pixels() -> (u16, u16) {
    match crossterm::terminal::window_size() {
        Ok(w) if w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0 => (w.width / w.columns, w.height / w.rows),
        _ => (8, 16),
    }
}

fn read_until_da(timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let mut pfd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd for stdin
        let rc = unsafe { libc::poll(&mut pfd, 1, left.as_millis() as i32) };
        if rc <= 0 {
            break;
        }
        // SAFETY: reading into a local buffer of the given size
        let n = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
        let s = String::from_utf8_lossy(&buf);
        if let Some(i) = s.find("\x1b[?")
            && s[i..].contains('c')
        {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn parse_rgb(s: &str) -> Option<Rgb> {
    let spec = s.strip_prefix("rgb:")?;
    let mut it = spec.split('/').map(|p| {
        let p: String = p.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        let v = u16::from_str_radix(&p, 16).ok()?;
        // Scale 1 to 4 hex digits to 8 bits
        Some(match p.len() {
            1 => (v * 17) as u8,
            2 => v as u8,
            3 => (v >> 4) as u8,
            _ => (v >> 8) as u8,
        })
    });
    Some(Rgb { r: it.next()??, g: it.next()??, b: it.next()?? })
}

pub fn parse(reply: &str) -> OuterColors {
    let mut c = OuterColors::default();
    for part in reply.split("\x1b]").skip(1) {
        let body = part.split(['\x07', '\x1b']).next().unwrap_or("");
        let fields: Vec<&str> = body.split(';').collect();
        match fields.as_slice() {
            ["10", v] => c.fg = parse_rgb(v),
            ["11", v] => c.bg = parse_rgb(v),
            ["4", i, v] => {
                if let Ok(i) = i.parse::<usize>()
                    && i < 16
                {
                    c.palette[i] = parse_rgb(v);
                }
            }
            _ => {}
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        let r = "\x1b]10;rgb:ffff/eeee/dddd\x1b\\\x1b]11;rgb:12/34/56\x07\x1b]4;3;rgb:aaaa/bbbb/cccc\x1b\\\x1b[?62;22c";
        let c = parse(r);
        assert_eq!(c.fg, Some(Rgb { r: 0xff, g: 0xee, b: 0xdd }));
        assert_eq!(c.bg, Some(Rgb { r: 0x12, g: 0x34, b: 0x56 }));
        assert_eq!(c.palette[3], Some(Rgb { r: 0xaa, g: 0xbb, b: 0xcc }));
        assert_eq!(c.palette[0], None);
        assert!(!has_images(r));
        assert!(has_images("\x1b_Gi=31;OK\x1b\\\x1b[?62c"));
        assert!(!has_images("\x1b_Gi=31;ENOTSUPPORTED:no\x1b\\"));
    }
}
