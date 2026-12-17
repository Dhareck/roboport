//! Agent API: requests from `roboport-agent` in a DevVM to the runner.
//! The guest agent forwards the bytes; only the runner decodes them, because all VM data is untrusted

use serde::{Deserialize, Serialize};

use crate::{AgentStatus, Isolation, SessionId};

/// Unix socket of the guest agent for `roboport-agent`
pub const AGENT_SOCKET: &str = "/run/roboport/agent.sock";
/// Limit for one request or one reply payload
pub const MAX_AGENT_MSG: usize = 16 * 1024;

/// Network access for a new session; replaces the access of the parent
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkReq {
    pub presets: Vec<String>,
    pub allow: Vec<String>,
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCreate {
    pub name: Option<String>,
    /// A harness from the runner config; None starts a shell
    pub harness: Option<String>,
    pub prompt: Option<String>,
    pub isolation: Isolation,
    /// None: the network access of the parent
    pub network: Option<NetworkReq>,
    /// Env var names of secrets from the `[devvm] secret_env` config. None: the secrets of the parent
    pub secrets: Option<Vec<String>>,
    /// None: same as the parent
    pub github: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentRequest {
    Whoami,
    CreateSession(AgentCreate),
    /// Sessions that this session started
    ListChildren,
    /// Stop a session that this session started
    KillChild(SessionId),
    /// This session is finished. A hint only: nothing stops and nothing is deleted
    Done {
        recap: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessInfo {
    pub presets: Vec<String>,
    pub allow: Vec<String>,
    pub ports: Vec<u16>,
    /// Env var names of the secrets
    pub secrets: Vec<String>,
    pub github: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildInfo {
    pub id: SessionId,
    pub name: String,
    pub status: AgentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentOk {
    Whoami { session: SessionId, name: String, access: AccessInfo },
    Created(SessionId),
    Children(Vec<ChildInfo>),
    Killed,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentReply {
    Ok(AgentOk),
    /// The rule or the user said no
    Denied(String),
    Error(String),
}

/// One line of an approval prompt. The runner writes all text
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalLine {
    /// This line is more access than the asking session has
    pub wider: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalInfo {
    pub id: u64,
    pub session: SessionId,
    pub title: String,
    pub lines: Vec<ApprovalLine>,
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("request of {0} bytes is larger than the limit")]
    TooLarge(usize),
    #[error("bad request: {0}")]
    Bad(#[from] postcard::Error),
    #[error("bad request: extra bytes after the request")]
    Trailing,
}

/// Payload without a frame header
pub fn to_payload<T: Serialize>(msg: &T) -> Vec<u8> {
    postcard::to_stdvec(msg).expect("serialize agent message")
}

/// Strict decode: size limit, and no bytes after the value
pub fn from_payload<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T, DecodeError> {
    if data.len() > MAX_AGENT_MSG {
        return Err(DecodeError::TooLarge(data.len()));
    }
    let (v, rest) = postcard::take_from_bytes(data)?;
    if !rest.is_empty() {
        return Err(DecodeError::Trailing);
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_strict() {
        let req = AgentRequest::CreateSession(AgentCreate {
            name: Some("helper".into()),
            harness: None,
            prompt: None,
            isolation: Isolation::DevVm,
            network: Some(NetworkReq { presets: vec!["agent".into()], allow: vec![], ports: vec![443] }),
            secrets: None,
            github: Some(false),
        });
        let mut data = to_payload(&req);
        assert_eq!(from_payload::<AgentRequest>(&data).unwrap(), req);
        let done = AgentRequest::Done { recap: Some("all tests pass".into()) };
        assert_eq!(from_payload::<AgentRequest>(&to_payload(&done)).unwrap(), done);
        assert_eq!(from_payload::<AgentOk>(&to_payload(&AgentOk::Done)).unwrap(), AgentOk::Done);
        data.push(0);
        assert!(matches!(from_payload::<AgentRequest>(&data), Err(DecodeError::Trailing)));
        assert!(from_payload::<AgentRequest>(&[200, 1, 2]).is_err());
        assert!(from_payload::<AgentRequest>(&[]).is_err());
        assert!(matches!(from_payload::<AgentRequest>(&vec![0; MAX_AGENT_MSG + 1]), Err(DecodeError::TooLarge(_))));
    }
}
