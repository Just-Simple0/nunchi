//! The contract every agent adapter implements.

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::model::{Capabilities, EventKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    Delivered,
    Progress(String),
    /// The final answer; completes the task.
    Reply(String),
    /// The task cannot finish; fails it.
    Failed(String),
}

impl ProviderEvent {
    pub(crate) fn kind(&self) -> EventKind {
        match self {
            Self::Delivered => EventKind::Delivered,
            Self::Progress(_) => EventKind::Progress,
            Self::Reply(_) => EventKind::Reply,
            Self::Failed(_) => EventKind::Failed,
        }
    }

    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Delivered => "",
            Self::Progress(text) | Self::Reply(text) | Self::Failed(text) => text,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OutboundTask {
    pub id: String,
    pub prompt: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("{0}")]
    Failed(String),
    #[error("the hub is no longer recording events for this task")]
    SinkClosed,
}

/// Where an adapter reports task events. Adapters may clone and keep it to
/// report replies that arrive after `send` returns.
#[derive(Debug, Clone)]
pub struct EventSink(mpsc::UnboundedSender<ProviderEvent>);

impl EventSink {
    pub(crate) fn new(sender: mpsc::UnboundedSender<ProviderEvent>) -> Self {
        Self(sender)
    }

    pub fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.0.send(event).map_err(|_| ProviderError::SinkClosed)
    }
}

#[async_trait]
pub trait Provider: Send + Sync + 'static {
    /// Stable agent id used in CLI commands and MCP tools, e.g. `pickle`.
    fn id(&self) -> &str;

    fn capabilities(&self) -> Capabilities;

    /// Delivers the task and reports what happens through `sink`.
    /// An error or panic adds a failed event after queued events. The first
    /// recorded reply or failure determines the task; later events are logged.
    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError>;
}
