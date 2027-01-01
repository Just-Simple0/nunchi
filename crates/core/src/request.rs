//! Requests are not tasks. Only the owner's view carries the framing nonce.

use crate::text::ExternalText;
use serde::{Deserialize, Serialize};

pub const MAX_PENDING: u32 = 3;
pub const MAX_DAILY: u32 = 10;
pub const DAY_MS: i64 = 86_400_000;
pub const EXPIRY_MS: i64 = 3 * DAY_MS;
pub const MAX_TEXT_CHARS: usize = 20_000;
pub const MAX_ANSWER_UNITS: usize = 100_000;

/// `requester` comes from the authenticated inbox, not the submitted fields.
#[derive(Clone, Copy)]
pub struct NewRequest<'a> {
    pub requester: &'a str,
    pub recipient: &'a str,
    pub text: &'a str,
    pub idempotency_key: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Pending,
    Confirmed,
    Declined,
    Expired,
}

impl RequestState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Confirmed => "confirmed",
            Self::Declined => "declined",
            Self::Expired => "expired",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [
            Self::Pending,
            Self::Confirmed,
            Self::Declined,
            Self::Expired,
        ]
        .into_iter()
        .find(|state| state.as_str() == text)
    }
}

/// Owner filters. An id selects a single request for its full preview.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestQuery {
    pub id: Option<String>,
    pub state: Option<RequestState>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AgentRequest {
    pub id: String,
    pub requester: String,
    pub recipient: String,
    pub text: ExternalText,
    /// The first filing changed beyond line-ending normalization.
    pub cleaned: bool,
    pub nonce: String,
    pub state: RequestState,
    pub created_ms: i64,
    pub expires_ms: i64,
    pub decided_ms: Option<i64>,
    pub task_id: Option<String>,
}

/// The requester sees task progress instead of the owner's confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Declined,
    Expired,
    Submitted,
    Working,
    Completed,
    Failed,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RequestView {
    pub id: String,
    pub recipient: String,
    pub created_ms: i64,
    pub expires_ms: i64,
    pub state: RequestStatus,
    pub answer: Option<ExternalText>,
    pub truncated: bool,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    InvalidKey,
    Off,
    Missing,
    KeyReused,
    TooLong,
    Empty,
    InvalidRecipient,
    TooManyOpen,
    DailyLimit,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RequestPage<T> {
    pub requests: Vec<T>,
    pub more: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    Request(RequestView),
    List(RequestPage<RequestView>),
    Refused(Refusal),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RequestAction {
    File {
        to: String,
        text: ExternalText,
        idempotency_key: String,
    },
    List,
    Get(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Decision {
    Confirm {
        language: crate::relay::Language,
        shown: String,
    },
    Decline,
}

/// A late decision reports the stored outcome, never another delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOutcome {
    Delivered(String),
    Declined,
    Expired,
    Unknown,
    TextDiffers,
    RouteOff,
    Unregistered,
    TooLong,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AgentRequests {
    pub page: RequestPage<AgentRequest>,
    /// Only registered inboxes; true when the owner has turned requests on.
    pub requesters: std::collections::BTreeMap<String, bool>,
}

// IPC envelopes implement Debug. Keep bodies and answers out of diagnostics.
impl std::fmt::Debug for RequestAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::File { .. } => "File",
            Self::List => "List",
            Self::Get(_) => "Get",
        })
    }
}
impl std::fmt::Debug for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Confirm { .. } => "Confirm",
            Self::Decline => "Decline",
        })
    }
}
impl std::fmt::Debug for RequestOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Request(_) => "Request",
            Self::List(_) => "List",
            Self::Refused(_) => "Refused",
        })
    }
}
impl std::fmt::Debug for AgentRequests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRequests")
            .field("count", &self.page.requests.len())
            .finish_non_exhaustive()
    }
}
