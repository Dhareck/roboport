//! Watches the output stream for OSC sequences that the emulator ignores:
//! notifications (OSC 9, 99, 777), progress (OSC 9;4) and the roboport status hook (OSC 7701)

const MAX_OSC: usize = 8192;
/// Longest OSC string that the emulator may see. The emulator keeps the whole string in memory,
/// so the scanner cuts a longer one with CAN. Only OSC 52 (copy to clipboard) may be long
const MAX_OSC_VT: usize = 4096;
const MAX_OSC_52: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscEvent {
    Notify {
        title: String,
        body: String,
    },
    /// ConEmu/Windows Terminal progress state: 0 none, 1 normal, 2 error, 3 busy, 4 paused
    Progress(u8),
    /// From the harness hooks: question, plan, permission or clear
    Wait(String),
    /// OSC 7501 report of the root record (Program Status Protocol)
    ProgramStatus { state: String, kind: Option<String> },
    /// OSC 7501 support query
    StatusQuery,
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
}

#[derive(Default)]
pub struct OscScanner {
    state: State,
    buf: Vec<u8>,
    /// Bytes of the OSC string so far, also the ones that `buf` does not keep
    len: usize,
}

impl OscScanner {
    /// Reads `bytes` and returns the positions where the emulator must see CAN, because a
    /// string is too long
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<OscEvent>) -> Vec<usize> {
        let mut cuts = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            // Most output holds no escape at all: skip to the next one
            if matches!(self.state, State::Ground) {
                match bytes[i..].iter().position(|&b| b == 0x1b) {
                    Some(n) => i += n,
                    None => return cuts,
                }
            }
            let b = bytes[i];
            i += 1;
            self.state = match std::mem::take(&mut self.state) {
                State::Ground => {
                    if b == 0x1b {
                        State::Esc
                    } else {
                        State::Ground
                    }
                }
                State::Esc => match b {
                    b']' => {
                        self.buf.clear();
                        self.len = 0;
                        State::Osc
                    }
                    0x1b => State::Esc,
                    _ => State::Ground,
                },
                State::Osc => match b {
                    0x07 => {
                        self.finish(out);
                        State::Ground
                    }
                    0x1b => State::OscEsc,
                    // CAN and SUB abort the sequence
                    0x18 | 0x1a => State::Ground,
                    _ => {
                        self.len += 1;
                        if self.buf.len() < MAX_OSC {
                            self.buf.push(b);
                        }
                        let limit = if self.buf.starts_with(b"52;") { MAX_OSC_52 } else { MAX_OSC_VT };
                        if self.len > limit {
                            cuts.push(i - 1);
                            self.buf.clear();
                            State::Ground
                        } else {
                            State::Osc
                        }
                    }
                },
                State::OscEsc => {
                    if b == b'\\' {
                        self.finish(out);
                        State::Ground
                    } else if b == b']' {
                        self.buf.clear();
                        self.len = 0;
                        State::Osc
                    } else {
                        State::Ground
                    }
                }
            };
        }
        cuts
    }

    fn finish(&mut self, out: &mut Vec<OscEvent>) {
        let text = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        if let Some(ev) = parse(&text) {
            out.push(ev);
        }
    }
}

fn parse(text: &str) -> Option<OscEvent> {
    let (code, rest) = text.split_once(';').unwrap_or((text, ""));
    match code {
        "9" => {
            if let Some(p) = rest.strip_prefix("4;") {
                let state = p.split(';').next()?.parse().ok()?;
                Some(OscEvent::Progress(state))
            } else {
                Some(OscEvent::Notify { title: String::new(), body: rest.to_owned() })
            }
        }
        "777" => {
            let mut parts = rest.splitn(3, ';');
            if parts.next()? != "notify" {
                return None;
            }
            let title = parts.next().unwrap_or("").to_owned();
            let body = parts.next().unwrap_or("").to_owned();
            Some(OscEvent::Notify { title, body })
        }
        "99" => {
            let (meta, payload) = rest.split_once(';')?;
            // Base64 payloads (e=1) and partial chunks (d=0) are not worth decoding here
            let fields: Vec<&str> = meta.split(':').collect();
            let encoded = fields.contains(&"e=1");
            let is_body = fields.contains(&"p=body");
            let payload = if encoded { String::new() } else { payload.to_owned() };
            Some(if is_body {
                OscEvent::Notify { title: String::new(), body: payload }
            } else {
                OscEvent::Notify { title: payload, body: String::new() }
            })
        }
        "7701" => rest.strip_prefix("roboport;").map(|k| OscEvent::Wait(k.to_owned())),
        "7501" => parse_program_status(rest),
        _ => None,
    }
}

/// `key=value(:key=value)*`. Only the root record counts: a report with an `id` is about a sub task
fn parse_program_status(rest: &str) -> Option<OscEvent> {
    if rest == "?" {
        return Some(OscEvent::StatusQuery);
    }
    let (mut state, mut kind) = (None, None);
    for pair in rest.split(':') {
        match pair.split_once('=')? {
            ("state", v) => state = Some(v),
            ("kind", v) => kind = Some(v),
            ("id", _) => return None,
            _ => {}
        }
    }
    let state = state.filter(|s| ["idle", "working", "done", "blocked", "error", "clear"].contains(s))?;
    let kind = kind.filter(|k| ["permission", "question", "auth"].contains(k)).map(str::to_owned);
    Some(OscEvent::ProgramStatus { state: state.to_owned(), kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(chunks: &[&[u8]]) -> Vec<OscEvent> {
        let mut s = OscScanner::default();
        let mut out = Vec::new();
        for c in chunks {
            s.feed(c, &mut out);
        }
        out
    }

    #[test]
    fn notify_variants() {
        assert_eq!(scan(&[b"x\x1b]9;hello\x07y"]), vec![OscEvent::Notify { title: "".into(), body: "hello".into() }]);
        assert_eq!(
            scan(&[b"\x1b]777;notify;Claude;needs input\x1b\\"]),
            vec![OscEvent::Notify { title: "Claude".into(), body: "needs input".into() }]
        );
        assert_eq!(
            scan(&[b"\x1b]99;i=1:p=body;done\x1b\\"]),
            vec![OscEvent::Notify { title: "".into(), body: "done".into() }]
        );
    }

    #[test]
    fn progress_split_across_reads() {
        assert_eq!(scan(&[b"\x1b]9;", b"4;3;", b"0\x07"]), vec![OscEvent::Progress(3)]);
        assert_eq!(scan(&[b"\x1b]9;4;0\x1b", b"\\"]), vec![OscEvent::Progress(0)]);
    }

    #[test]
    fn program_status() {
        let st = |state: &str, kind: Option<&str>| OscEvent::ProgramStatus {
            state: state.into(),
            kind: kind.map(Into::into),
        };
        assert_eq!(scan(&[b"\x1b]7501;state=working:app=pi:msg=aGk=\x07"]), vec![st("working", None)]);
        assert_eq!(
            scan(&[b"\x1b]7501;state=blocked:kind=permission\x1b\\"]),
            vec![st("blocked", Some("permission"))]
        );
        assert_eq!(scan(&[b"\x1b]7501;state=blocked:kind=other\x07"]), vec![st("blocked", None)]);
        assert_eq!(scan(&[b"\x1b]7501;?\x07"]), vec![OscEvent::StatusQuery]);
        // Sub records, unknown states and bad text are ignored
        assert!(scan(&[b"\x1b]7501;id=7:state=working\x07"]).is_empty());
        assert!(scan(&[b"\x1b]7501;state=sleeping\x07"]).is_empty());
        assert!(scan(&[b"\x1b]7501;state\x07\x1b]7501;\x07\x1b]7501;app=pi\x07"]).is_empty());
    }

    #[test]
    fn ignores_other_osc() {
        assert!(scan(&[b"\x1b]0;title\x07\x1b]8;;http://x\x07"]).is_empty());
    }
}
