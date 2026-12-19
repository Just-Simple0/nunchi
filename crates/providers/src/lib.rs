use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};

pub fn builtin() -> Vec<Arc<dyn Provider>> {
    vec![Arc::new(Echo)]
}

/// Replies with the prompt it was given; checks the hub end to end without a real agent.
pub struct Echo;

#[async_trait]
impl Provider for Echo {
    fn id(&self) -> &str {
        "echo"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Delivered)?;
        sink.emit(ProviderEvent::Reply(format!("echo: {}", task.prompt)))
    }
}
