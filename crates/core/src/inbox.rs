//! Durable pickup policy and the only operations exposed to the inbox server.
use crate::model::{TaskState, Transport};
use crate::request::{RequestAction, RequestOutcome};
use crate::text::ExternalText;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_EXPIRE_SECS: u32 = 86400;

pub(crate) enum ClaimRoute {
    BlockedInMemory,
    CheckLedger(Transport),
}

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
    /// Longest task this agent accepts, in UTF-16 units of its JSON-escaped text.
    pub max_task_chars: Option<usize>,
}

impl Policy {
    pub const fn reply_body_limit(&self) -> usize {
        self.max_reply_bytes
            .saturating_mul(JSON_EXPANSION)
            .saturating_add(BODY_OVERHEAD)
    }

    pub(crate) fn check_task(&self, agent: &str, prompt: &str) -> Result<()> {
        let Some(limit) = self.max_task_chars else {
            return Ok(());
        };
        let length = escaped_len(prompt);
        if length > limit {
            return Err(Error::TaskTooLong {
                agent: agent.to_owned(),
                length,
                limit,
            });
        }
        Ok(())
    }
}

/// UTF-16 units `text` takes inside a JSON string as serde_json writes it, without the quotes.
/// Clients may count either characters or UTF-16 units; the latter is never the smaller.
pub(crate) fn escaped_len(text: &str) -> usize {
    text.chars()
        .map(|ch| match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => ch.len_utf16(),
        })
        .sum()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub text: ExternalText,
    #[serde(rename = "final")]
    pub is_final: bool,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Request(RequestAction),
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

impl Action {
    /// False when the action names a task by something other than the hyphenated,
    /// 36-byte UUID the hub issues, so no such task can exist.
    pub fn has_valid_id(&self) -> bool {
        match self {
            Self::List
            | Self::Count
            | Self::Request(RequestAction::List | RequestAction::File { .. }) => true,
            Self::Request(RequestAction::Get(id))
            | Self::Get(id)
            | Self::Claim(id)
            | Self::Reply { id, .. } => id.len() == 36 && uuid::Uuid::try_parse(id).is_ok(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub id: String,
    pub created_at: i64,
    pub preview: ExternalText,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Request(RequestOutcome),
    List(Vec<Preview>),
    Count(i64),
    Task {
        #[serde(default)]
        requester: Option<String>,
        id: String,
        text: ExternalText,
        state: TaskState,
        claims: u32,
    },
    Claimed {
        lease_expires_at: i64,
        lease: String,
        claims: u32,
    },
    Replied {
        state: TaskState,
        /// True when an earlier reply with this key was found and nothing new was recorded.
        replayed: bool,
    },
    /// Not recorded: the key already belongs to a reply of the other kind (progress or final).
    KeyReused,
    ProgressLimit,
    RouteOff,
    Missing,
    Conflict,
    TooLarge,
    InvalidKey,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_length_matches_what_serde_json_writes() {
        for ch in ('\0'..='\u{ff}').chain(['가', '\u{2028}', '🌊']) {
            let json = serde_json::to_string(&ch).unwrap();
            assert_eq!(
                escaped_len(&ch.to_string()),
                json.encode_utf16().count() - 2,
                "{ch:?}"
            );
        }
    }
}
