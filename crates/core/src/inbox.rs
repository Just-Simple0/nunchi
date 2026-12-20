//! Durable pickup policy and the only operations exposed to the inbox server.
use crate::model::TaskState;
use serde::{Deserialize, Serialize};

pub const DEFAULT_EXPIRE_SECS: u32 = 86400;

// A control byte can become six JSON bytes on both hops. Reserve another 4 KiB
// beyond the HTTP body for the IPC envelope, agent, task id, lease and newline.
const JSON_EXPANSION: usize = 6;
const BODY_OVERHEAD: usize = 4096;
pub const MAX_REPLY_TEXT_BYTES: usize =
    (crate::ipc::MAX_REQUEST_BYTES - BODY_OVERHEAD - 4096) / JSON_EXPANSION;

#[derive(Clone, Copy)]
pub struct Policy {
    pub max_claims: u32,
    pub lease_secs: u32,
    pub expire_secs: u32,
    pub max_reply_bytes: usize,
}

impl Policy {
    pub const fn reply_body_limit(&self) -> usize {
        self.max_reply_bytes
            .saturating_mul(JSON_EXPANSION)
            .saturating_add(BODY_OVERHEAD)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    List,
    Count,
    Get(String),
    Claim(String),
    Reply {
        id: String,
        lease: Option<String>,
        answer: Answer,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub id: String,
    pub created_at: i64,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    List(Vec<Preview>),
    Count(i64),
    Task {
        id: String,
        text: String,
        state: TaskState,
        claims: u32,
    },
    Claimed {
        lease_expires_at: i64,
        lease: String,
        claims: u32,
    },
    Replied(TaskState),
    Missing,
    Conflict,
    TooLarge,
    InvalidKey,
}
