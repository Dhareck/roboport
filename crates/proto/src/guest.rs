//! Messages between the runner and the guest agent in a DevVM, over one vsock connection

use serde::{Deserialize, Serialize};

use crate::Size;

/// Guest listens here for the runner
pub const GUEST_PORT: u32 = 1024;
/// Guest connects here (on the host, CID 2) for the egress proxy
pub const PROXY_PORT: u32 = 3128;

pub type ProcId = u64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exec {
    pub id: ProcId,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub size: Size,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostToGuest {
    Exec(Exec),
    Input { id: ProcId, data: Vec<u8> },
    Resize { id: ProcId, size: Size },
    Kill { id: ProcId },
    /// Write a file as the agent user, mode 0600 (config sync)
    WriteFile { path: String, data: Vec<u8> },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestToHost {
    Ready { version: u32 },
    Output { id: ProcId, data: Vec<u8> },
    Exited { id: ProcId, code: i32 },
    Error { id: Option<ProcId>, msg: String },
}
