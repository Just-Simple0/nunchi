use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    Capabilities, Delivery, EventKind, HistoryQuery, Route, TaskState, Transport,
};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};

/// Reports progress, then a suspension signal on its first send; replies afterwards.
struct Suspending(AtomicBool);

#[async_trait]
impl Provider for Suspending {
    fn id(&self) -> &str {
        "suspending"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Delivered)?;
        if self.0.swap(false, Ordering::SeqCst) {
            sink.emit(ProviderEvent::Progress("checking".into()))?;
            return Err(ProviderError::Blocked {
                reason: "account suspended".into(),
            });
        }
        sink.emit(ProviderEvent::Reply(format!("ok: {}", task.prompt)))
    }
}

fn route<'a>(routes: &'a [Route], agent: &str) -> &'a Route {
    routes.iter().find(|route| route.agent == agent).unwrap()
}

#[tokio::test]
async fn blocked_send_disables_route_until_confirmed_enable() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(
        ledger,
        vec![
            Arc::new(Suspending(AtomicBool::new(true))),
            Arc::new(Steady),
        ],
    )
    .unwrap();
    let bound = Duration::from_secs(2);
    let task = hub.submit("suspending", "hello").await.unwrap();
    let failed = hub.wait(&task.id, bound).await.unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(
        failed.error.as_deref(),
        Some("route blocked by the agent: account suspended")
    );
    let kinds: Vec<_> = hub
        .history(&HistoryQuery {
            agent: Some("suspending".into()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Progress,
            EventKind::Failed
        ]
    );

    let routes = hub.routes().await.unwrap();
    let block = route(&routes, "suspending").disabled.clone().unwrap();
    assert_eq!(route(&routes, "suspending").transport, Transport::Private);
    assert_eq!(block.reason, "account suspended");
    assert_eq!(route(&routes, "steady").disabled, None);
    assert!(matches!(
        hub.submit("suspending", "again").await,
        Err(Error::RouteDisabled { agent, transport: Transport::Private, reason })
            if agent == "suspending" && reason == "account suspended"
    ));
    assert_eq!(
        hub.history(&HistoryQuery {
            search: Some("again".into()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap(),
        [],
        "a rejected submission is not recorded"
    );
    let other = hub.submit("steady", "x").await.unwrap();
    assert_eq!(
        hub.wait(&other.id, bound).await.unwrap().state,
        TaskState::Completed
    );

    assert!(matches!(
        hub.enable_route("suspending", block.changed_ms - 1).await,
        Err(Error::RouteNotConfirmed(agent)) if agent == "suspending"
    ));
    let enabled = hub
        .enable_route("suspending", block.changed_ms)
        .await
        .unwrap();
    assert_eq!(enabled.disabled, None);
    assert!(matches!(
        hub.enable_route("suspending", block.changed_ms).await,
        Err(Error::RouteNotConfirmed(_))
    ));
    assert_eq!(
        route(&hub.routes().await.unwrap(), "suspending").disabled,
        None
    );
    let task = hub.submit("suspending", "after").await.unwrap();
    let done = hub.wait(&task.id, bound).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(done.result.as_deref(), Some("ok: after"));
}

struct Steady;

#[async_trait]
impl Provider for Steady {
    fn id(&self) -> &str {
        "steady"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Reply("steady".into()))
    }
}
