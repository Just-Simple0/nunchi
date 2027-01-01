//! The contract every agent adapter implements.
//!
//! An adapter sees three hub-facing handles and nothing of the ledger behind them:
//! - [`EventSink::emit`] reports task events. It returns [`ProviderError::SinkClosed`]
//!   once the hub will no longer record events (the daemon is shutting down); a
//!   background poll loop should stop on that error. It returns [`ProviderError::Failed`]
//!   while [`QUEUE`] events of the task already wait to be recorded. The ledger omits
//!   excess progress reports and records one notice. A shutdown timeout is logged.
//! - [`EventSink::emit_with_state`] reports an event and changes a state value together:
//!   even an omitted progress report advances the state. It waits for room in the queue.
//! - [`EventSink::state`] is a per-agent key-value store that survives restarts,
//!   e.g. for a polling cursor. Keys are scoped to the adapter's agent id.
//! - Returning [`ProviderError::Blocked`] from `send` (even after emitting events)
//!   tells the hub the agent signalled an account suspension or block: the hub turns
//!   this agent's route off, fails the task with the reason, and rejects later
//!   submissions until a person re-enables the route with `nunchi route enable`.
//! - [`StateStore::block_found`] tells the hub about such a signal that `send` cannot return yet.

use crate::text::ExternalText;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{mpsc, mpsc::error::TrySendError, oneshot, watch};
use tokio::time::Instant;

use crate::ledger::Ledger;
use crate::model::{ApprovalKind, ApprovalOutcome, Capabilities, EventKind};

/// An approval the agent asked the user for. `key` is the agent's own id for the
/// request and must be unique per agent; emitting the same key again updates it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub key: String,
    pub kind: ApprovalKind,
    pub question: ExternalText,
    pub options: Vec<ExternalText>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    Delivered,
    LeaseExpired,
    Progress(ExternalText),
    /// An adapter's own bounded diagnostic, never a message from the assistant.
    Note(String),
    /// The final answer; completes the task.
    Reply(ExternalText),
    /// The task cannot finish; fails it.
    Failed(ExternalText),
    /// Records the request as pending and moves the task to `input_required`
    /// (choice) or `awaiting_approval` (card, otp).
    Approval(ApprovalRequest),
    /// Closes the agent's request `key`. When the task has no other pending
    /// approval it returns to `working`.
    ApprovalResolved {
        key: String,
        outcome: ApprovalOutcome,
    },
}

impl ProviderEvent {
    pub(crate) fn kind(&self) -> EventKind {
        match self {
            Self::Delivered => EventKind::Delivered,
            Self::LeaseExpired => EventKind::LeaseExpired,
            Self::Progress(_) | Self::Note(_) => EventKind::Progress,
            Self::Reply(_) => EventKind::Reply,
            Self::Failed(_) => EventKind::Failed,
            Self::Approval(_) => EventKind::Approval,
            Self::ApprovalResolved { .. } => EventKind::ApprovalResolved,
        }
    }

    pub(crate) fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Delivered => Cow::Borrowed(""),
            Self::LeaseExpired => Cow::Borrowed("lease expired; available for pickup"),
            Self::Note(text) => Cow::Borrowed(text),
            Self::Progress(text) | Self::Reply(text) | Self::Failed(text) => {
                Cow::Borrowed(text.raw())
            }
            Self::Approval(request) => Cow::Borrowed(request.question.raw()),
            Self::ApprovalResolved { key, outcome } => Cow::Owned(format!(
                "{key} {}",
                crate::model::ApprovalState::from(*outcome).as_str()
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OutboundTask {
    pub id: String,
    pub prompt: ExternalText,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("{}", .0.shown())]
    Failed(ExternalText),
    #[error("the hub is no longer recording events for this task")]
    SinkClosed,
    /// The agent signalled a suspension, warning or login block; the hub disables the route.
    #[error("{}", blocked(&reason.shown(), None))]
    Blocked { reason: ExternalText },
    /// Like `Blocked`, with a `note` about this one task that the route's reason must not carry.
    #[error("{}", blocked(&reason.shown(), Some(note)))]
    BlockedWithNote {
        reason: ExternalText,
        note: &'static str,
    },
    #[error("provider state: {0}")]
    State(crate::Error),
}

pub(crate) fn blocked(reason: &str, note: Option<&str>) -> String {
    let mut text = format!("route blocked by the agent: {reason}");
    if let Some(note) = note {
        text.push_str("; ");
        text.push_str(note);
    }
    text
}

/// Events of one task that can wait to be recorded. A whole Muse task may report about 2,000,
/// and the ledger takes this many in well under a second.
pub const QUEUE: usize = 4096;

/// An emitted event on its way to the ledger, with a state change to store alongside it.
pub(crate) struct Queued {
    pub event: ProviderEvent,
    pub write: Option<StateWrite>,
}

pub(crate) struct StateWrite {
    pub key: String,
    pub value: String,
    pub done: oneshot::Sender<crate::Result<()>>,
}

impl From<ProviderEvent> for Queued {
    fn from(event: ProviderEvent) -> Self {
        Self { event, write: None }
    }
}

/// Where an adapter reports task events. Adapters may clone and keep it to
/// report replies that arrive after `send` returns.
#[derive(Debug, Clone)]
pub struct EventSink {
    events: mpsc::Sender<Queued>,
    state: StateStore,
    task_id: Arc<str>,
}

impl EventSink {
    pub(crate) fn new(events: mpsc::Sender<Queued>, state: StateStore, task_id: &str) -> Self {
        Self {
            events,
            state,
            task_id: task_id.into(),
        }
    }

    pub fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events.try_send(event.into()).map_err(|err| match err {
            TrySendError::Closed(_) => ProviderError::SinkClosed,
            TrySendError::Full(_) => {
                // Never recorded, so nothing is passed on by itself after it.
                self.state.ledger.lose(&self.task_id);
                ProviderError::Failed(format!(
                    "the agent reported events faster than they could be recorded; {QUEUE} are waiting"
                ).into())
            }
        })
    }

    /// Records `event`, after every event emitted before it, and stores `value` under the
    /// agent's state `key` in one ledger transaction. Returns once that is done; on an error
    /// neither is stored. Omitting excess progress still stores `value`.
    pub async fn emit_with_state(
        &self,
        event: ProviderEvent,
        key: &str,
        value: &str,
    ) -> Result<(), ProviderError> {
        let (done, stored) = oneshot::channel();
        let write = StateWrite {
            key: key.to_owned(),
            value: value.to_owned(),
            done,
        };
        let mut place = Place {
            sink: self,
            taken: false,
        };
        let free = self.events.reserve().await;
        let free = free.map_err(|_| ProviderError::SinkClosed)?;
        free.send(Queued {
            event,
            write: Some(write),
        });
        place.taken = true;
        stored
            .await
            .map_err(|_| ProviderError::SinkClosed)?
            .map_err(ProviderError::State)
    }

    pub fn state(&self) -> &StateStore {
        &self.state
    }
}

/// An event that waits for a place in a full queue. Dropped before it has one, also because
/// its sender gave up, the event is never recorded.
struct Place<'a> {
    sink: &'a EventSink,
    taken: bool,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if !self.taken {
            self.sink.state.ledger.lose(&self.sink.task_id);
        }
    }
}

/// Persistent string values scoped to one agent id.
#[derive(Clone)]
pub struct StateStore {
    pub(crate) ledger: Arc<Ledger>,
    pub(crate) agent: Arc<str>,
    pub(crate) transport: crate::model::Transport,
    pub(crate) unrecorded_blocks: crate::hub::UnrecordedBlocks,
    pub(crate) block_cursor: Arc<std::sync::OnceLock<(String, String)>>,
    /// A block of this task that is not stored yet.
    pub(crate) found_block: Arc<Mutex<Option<ExternalText>>>,
    /// When the hub's stop has to be over, once it has begun.
    pub(crate) stop: watch::Receiver<Option<Instant>>,
}

impl StateStore {
    /// Call when a block signal is known but `send` still has to await something before it can
    /// return it. The route is then turned off however `send` ends, also when a stop cancels
    /// it. A reason that `send` returns replaces this one.
    pub fn block_found(&self, reason: &str) {
        *self
            .found_block
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(reason.into());
        // The hub looks for blocks one last time at the deadline.
        if self.stop.borrow().is_some_and(|at| Instant::now() >= at) {
            self.mark_found_block();
        }
    }

    /// Return a block immediately. The hub acknowledges the notice only after
    /// persisting the block, outside the adapter's cancellable polling future.
    pub fn block_at(&self, reason: &str, key: &str, cursor: String) -> ProviderError {
        self.block_cursor.get_or_init(|| (key.to_owned(), cursor));
        ProviderError::Blocked {
            reason: reason.into(),
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<String>, ProviderError> {
        let (agent, key) = (Arc::clone(&self.agent), key.to_owned());
        self.ledger
            .blocking(move |ledger| ledger.provider_state(&agent, &key))
            .await
            .map_err(ProviderError::State)
    }

    pub async fn set(&self, key: &str, value: &str) -> Result<(), ProviderError> {
        let (agent, key, value) = (Arc::clone(&self.agent), key.to_owned(), value.to_owned());
        self.ledger
            .blocking(move |ledger| ledger.set_provider_state(&agent, &key, &value))
            .await
            .map_err(ProviderError::State)
    }
}

impl std::fmt::Debug for StateStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateStore")
            .field("agent", &self.agent)
            .finish_non_exhaustive()
    }
}

/// Rendered character budget supplied by an adapter before the ledger is locked.
#[derive(Clone, Copy, Debug)]
pub struct TaskLimit {
    pub max: usize,
    pub overhead: usize,
    pub ampersand_extra: usize,
    pub angle_bracket_extra: usize,
}

impl TaskLimit {
    pub(crate) fn check(self, agent: &str, prompt: &str) -> crate::Result<()> {
        let length = prompt.chars().fold(self.overhead, |total, ch| {
            let extra = match ch {
                '&' => self.ampersand_extra,
                '<' | '>' => self.angle_bracket_extra,
                _ => 0,
            };
            total.saturating_add(1).saturating_add(extra)
        });
        if length > self.max {
            return Err(crate::Error::TaskTooLong {
                agent: agent.to_owned(),
                length,
                limit: self.max,
            });
        }
        Ok(())
    }
}

#[async_trait]
pub trait Provider: Send + Sync + 'static {
    /// Stable agent id used in CLI commands and MCP tools, e.g. `pickle`.
    fn id(&self) -> &str;

    fn capabilities(&self) -> Capabilities;

    /// Opt in to durable, pull-based delivery instead of a live send worker.
    fn inbox(&self) -> Option<crate::inbox::Policy> {
        None
    }

    /// A budget for the final message, independent of inbox delivery.
    fn task_limit(&self) -> Option<TaskLimit> {
        None
    }

    fn check_in(&self) -> Option<crate::model::CheckIn> {
        None
    }

    /// Delivers the task and reports what happens through `sink`.
    ///
    /// An adapter that can see approvals must not send while one is still open in the agent's
    /// app, also one from an earlier task: the agent could read the prompt as its answer. It
    /// emits that approval and fails the task unsent. The hub does not check this: it closes a
    /// task's approvals when the task ends, although the app may still hold them open.
    ///
    /// An error or panic adds a failed event after queued events. The first
    /// recorded reply or failure determines the task; later events are logged.
    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError>;

    /// Called after a person re-enabled this agent's route and the ledger committed it.
    /// An adapter that latches block signals (so tasks racing the hub's kill switch are
    /// not sent) clears its latch here; until then it should keep returning
    /// [`ProviderError::Blocked`].
    fn route_enabled(&self) {}
}
