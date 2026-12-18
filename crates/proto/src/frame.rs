//! Frames: u32 little-endian length, then a postcard payload

use serde::{Serialize, de::DeserializeOwned};

pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {0} bytes is larger than the limit")]
    TooLarge(usize),
    #[error("bad frame payload: {0}")]
    Decode(#[from] postcard::Error),
}

pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    // Serializing our own types into a Vec cannot fail
    let mut out = postcard::to_extend(msg, vec![0u8; 4]).expect("serialize frame");
    let len = (out.len() - 4) as u32;
    out[..4].copy_from_slice(&len.to_le_bytes());
    out
}

/// Collects bytes from a stream and yields whole messages
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    /// Start of the bytes that no message used yet; moving it is cheaper than shifting the buffer for each message
    pos: usize,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    pub fn next_msg<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        let rest = &self.buf[self.pos..];
        let Some(head) = rest.first_chunk::<4>() else { return Ok(None) };
        let len = u32::from_le_bytes(*head) as usize;
        if len > MAX_FRAME {
            return Err(FrameError::TooLarge(len));
        }
        let Some(payload) = rest[4..].get(..len) else { return Ok(None) };
        let msg = postcard::from_bytes(payload);
        self.pos += 4 + len;
        Ok(Some(msg?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[test]
    fn round_trip_split_input() {
        let msgs = vec![
            ClientMsg::Hello { version: PROTOCOL_VERSION, client: "test".into() },
            ClientMsg::Input { pane: 7, event: InputEvent::Key(KeyEvent::new(KeyCode::Char('x'), mods::CTRL)) },
            ClientMsg::CreateThread(CreateThread {
                name: Some("a".into()),
                cwd: None,
                command: CommandSpec::Harness { name: "claude".into(), prompt: Some("hi".into()) },
                isolation: Isolation::Naked,
                size: Size::new(80, 24),
                parent: None,
            }),
        ];
        let bytes: Vec<u8> = msgs.iter().flat_map(encode).collect();
        let mut dec = FrameDecoder::new();
        let mut out = Vec::new();
        // Feed one byte at a time to test partial frames
        for b in bytes {
            dec.push(&[b]);
            while let Some(m) = dec.next_msg::<ClientMsg>().unwrap() {
                out.push(m);
            }
        }
        assert_eq!(out, msgs);
    }

    #[test]
    fn many_small_frames_in_one_push() {
        let bytes: Vec<u8> = (0..5000).flat_map(|_| encode(&ClientMsg::Ping)).collect();
        let mut dec = FrameDecoder::new();
        dec.push(&bytes);
        let mut n = 0;
        while dec.next_msg::<ClientMsg>().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 5000);
        // The next push starts from the end of the old bytes
        dec.push(&encode(&ClientMsg::Ping)[..2]);
        assert!(dec.next_msg::<ClientMsg>().unwrap().is_none());
    }

    #[test]
    fn rejects_huge_frame() {
        let mut dec = FrameDecoder::new();
        dec.push(&(u32::MAX).to_le_bytes());
        assert!(matches!(dec.next_msg::<ClientMsg>(), Err(FrameError::TooLarge(_))));
    }
}
