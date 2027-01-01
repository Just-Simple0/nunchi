use crate::text::ExternalText;
use serde::{Deserialize, Serialize};

use crate::room::RoomRef;
use crate::run::StartRun;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Submitted,
    Working,
    /// The agent asked the user to pick an answer; the user replies in the agent's own app.
    InputRequired,
    /// The agent is waiting for the user to approve or confirm something in its own app.
    AwaitingApproval,
    Completed,
    Failed,
}

impl TaskState {
    /// Every state. One missing here cannot be read back from the ledger either.
    pub(crate) const ALL: [Self; 6] = [
        Self::Submitted,
        Self::Working,
        Self::InputRequired,
        Self::AwaitingApproval,
        Self::Completed,
        Self::Failed,
    ];

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }

    pub(crate) fn is_waiting_for_user(self) -> bool {
        matches!(self, Self::InputRequired | Self::AwaitingApproval)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Working => "working",
            Self::InputRequired => "input_required",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub agent: String,
    pub prompt: ExternalText,
    pub state: TaskState,
    pub result: Option<ExternalText>,
    pub error: Option<ExternalText>,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// The task failed after an agent claimed it from its inbox, so part of it may be done.
    /// Comes from the ledger's claim count, never from text an agent wrote.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maybe_handled: bool,
    /// The room it was sent from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<RoomRef>,
    /// The task whose reply it passes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TaskRef>,
    /// The latest tasks that pass on its reply, oldest first: up to [`MAX_PASSED_TO`], and one
    /// more where there are more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passed_to: Vec<TaskRef>,
}

/// How many of [`Task::passed_to`] are meant to be shown.
pub const MAX_PASSED_TO: usize = 20;

/// Another task, and the agent it was sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRef {
    pub id: String,
    pub agent: String,
}

/// What a request for a task may name beside the agent and the prompt.
#[derive(Debug, Clone, Copy, Default)]
pub struct AskOptions<'a> {
    pub idempotency_key: Option<&'a str>,
    /// The room to send the task from; the agent has to be in it.
    pub room_id: Option<&'a str>,
    /// The completed task whose reply the prompt passes on; it has to be in the same room.
    pub source_task_id: Option<&'a str>,
    /// Pass the replies on from here by the room's order; the agent has to be its first.
    pub run: Option<&'a StartRun>,
}

/// The answer to a request for a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    pub task: Task,
    /// The task was made by an earlier request with the same idempotency key, so this one sent nothing.
    pub existing: bool,
}

// Declare each kind and its ledger spelling together so ALL cannot omit a variant.
macro_rules! event_kinds {
    ($($kind:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum EventKind {
            $(#[serde(rename = $name)] $kind),+
        }

        impl EventKind {
            const ALL: &'static [Self] = &[$(Self::$kind),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$kind => $name),+
                }
            }
        }
    };
}

event_kinds! {
    Submitted => "submitted",
    LeaseExpired => "lease_expired",
    Delivered => "delivered",
    Progress => "progress",
    Reply => "reply",
    Failed => "failed",
    Approval => "approval",
    ApprovalResolved => "approval_resolved",
}

impl EventKind {
    /// Whether the ledger text contains approval details (a question or an agent's key).
    pub const fn hides_text(self) -> bool {
        match self {
            Self::Approval | Self::ApprovalResolved => true,
            Self::Submitted
            | Self::LeaseExpired
            | Self::Delivered
            | Self::Progress
            | Self::Reply
            | Self::Failed => false,
        }
    }

    /// Exclude these before matching or limiting a public history search.
    pub fn hidden_kinds() -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .filter(|k| k.hides_text())
            .collect()
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.as_str() == text)
    }
}

/// What an agent asks the user for. The user always answers in the agent's own app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    /// Pick one of the options; the task becomes `input_required`.
    Choice,
    /// Confirm an action such as a payment or booking; the task becomes `awaiting_approval`.
    Card,
    /// Enter a one-time code; the task becomes `awaiting_approval`.
    Otp,
}

impl ApprovalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Card => "card",
            Self::Otp => "otp",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "choice" => Some(Self::Choice),
            "card" => Some(Self::Card),
            "otp" => Some(Self::Otp),
            _ => None,
        }
    }

    pub(crate) fn waiting_state(self) -> TaskState {
        match self {
            Self::Choice => TaskState::InputRequired,
            Self::Card | Self::Otp => TaskState::AwaitingApproval,
        }
    }
}

/// How a pending approval ended, as reported by the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    Answered,
    Expired,
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Pending,
    Answered,
    Expired,
    Superseded,
    /// The task ended while the request was still pending; it no longer waits on an answer.
    Closed,
}

impl ApprovalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
            Self::Closed => "closed",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "answered" => Some(Self::Answered),
            "expired" => Some(Self::Expired),
            "superseded" => Some(Self::Superseded),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

impl From<ApprovalOutcome> for ApprovalState {
    fn from(outcome: ApprovalOutcome) -> Self {
        match outcome {
            ApprovalOutcome::Answered => Self::Answered,
            ApprovalOutcome::Expired => Self::Expired,
            ApprovalOutcome::Superseded => Self::Superseded,
        }
    }
}

/// An approval request recorded from an agent. `key` is the agent's own id for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub task_id: String,
    pub agent: String,
    pub key: String,
    pub kind: ApprovalKind,
    pub question: ExternalText,
    pub options: Vec<ExternalText>,
    pub state: ApprovalState,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// One agent's active transport and whether the kill switch turned it off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub agent: String,
    pub transport: Transport,
    pub disabled: Option<RouteBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteBlock {
    pub reason: ExternalText,
    pub changed_ms: i64,
    /// Identity of the reviewed reasons and transport, independent of persistence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    pub source: BlockSource,
}

/// Where a route block comes from. Every source rejects submissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockSource {
    /// Stored in the ledger; it survives daemon restarts.
    Ledger,
    /// The ledger refused to store it; a marker file next to the ledger keeps it across restarts.
    Marker,
    /// Neither the ledger nor a marker file took it; it is held in memory until the daemon restarts.
    Memory,
    /// The ledger's route state could not be read, so the route is treated as blocked.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event<T = ExternalText> {
    pub seq: i64,
    pub task_id: String,
    pub agent: String,
    pub kind: EventKind,
    pub text: T,
    pub ts_ms: i64,
    /// The room its task was sent from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<RoomRef>,
    /// The task whose reply its task passes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TaskRef>,
    /// This is the reply its completed task stored as the result, not a later one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_result: bool,
    /// Its task was made by the daemon to pass on a reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
}

impl<T> Event<T> {
    pub fn map_text<U>(self, map: impl FnOnce(T) -> U) -> Event<U> {
        Event {
            seq: self.seq,
            task_id: self.task_id,
            agent: self.agent,
            kind: self.kind,
            text: map(self.text),
            ts_ms: self.ts_ms,
            room: self.room,
            source: self.source,
            is_result: self.is_result,
            automatic: self.automatic,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub agent: Option<String>,
    pub search: Option<String>,
    /// Newest events to return; clamped to 1..=1000.
    pub limit: u32,
    /// Send even false: older daemons must refuse rather than return unfiltered history.
    #[serde(default)]
    pub include_details: bool,
    /// Event kinds left out before search matching and the limit apply, so a hidden
    /// event can neither match a search nor take a slot in the result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_kinds: Vec<EventKind>,
    /// Only this task's events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Only events of tasks sent from this room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
}

/// Which approvals to list, oldest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalQuery {
    /// Include the ones that are no longer pending.
    pub all: bool,
    /// Like HistoryQuery::include_details, always sent by clients that know this field.
    #[serde(default)]
    pub include_details: bool,
    /// Only this task's approvals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Keep at most this many, pending ones first and then the newest; clamped to 1..=1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Which tasks to list, newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskQuery {
    pub agent: Option<String>,
    /// Keep tasks in any of these states; empty keeps every state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<TaskState>,
    /// Clamped to 1..=200.
    pub limit: u32,
    /// The `next` cursor of the previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Only tasks sent from this room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
}

/// A task without its full prompt, result and error, so a page of rows stays small.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub agent: String,
    /// The first characters of the prompt.
    pub preview: ExternalText,
    pub state: TaskState,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// Same meaning as [`Task::maybe_handled`].
    pub maybe_handled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPage {
    pub tasks: Vec<TaskSummary>,
    /// Pass as `before` to get older tasks; `None` on the last page.
    pub next: Option<String>,
}

/// How an agent's replies reach the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// The adapter gets the reply while delivering the task.
    Sync,
    /// The adapter polls the agent for replies.
    Poll,
    /// The agent pushes replies to the hub.
    Push,
    /// The agent picks messages up on its own schedule; reply time is not bounded.
    Inbound,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Poll => "poll",
            Self::Push => "push",
            Self::Inbound => "inbound",
        }
    }
}

/// Which channel an adapter uses to talk to its agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// Runs inside the hub (built-in test agents).
    Local,
    /// The agent's private app API.
    Private,
    /// The agent's Slack integration.
    Slack,
    /// An official integration such as MCP Events or a remote connector.
    Official,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Private => "private",
            Self::Slack => "slack",
            Self::Official => "official",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "local" => Some(Self::Local),
            "private" => Some(Self::Private),
            "slack" => Some(Self::Slack),
            "official" => Some(Self::Official),
            _ => None,
        }
    }
}

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub delivery: Delivery,
    pub transport: Transport,
    /// Whether the hub can make the agent start on a task right away.
    pub wakeable: bool,
    pub files: bool,
    pub approvals: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: String,
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_in: Option<CheckIn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckIn {
    pub minimum_minutes: u16,
    pub quota_reset_hour: u8,
}
