//! Ported from oheasy `rust/src/muse/mod.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.
//! Private protocol; see docs/providers/muse.md for terms-of-service risks.

#[cfg(test)]
mod adapter_tests;
mod approvals;
mod auth;
mod budget;
mod chat;
mod gateway;
pub(super) mod login;
mod noise;
mod refusal;
mod rpc;
mod session;
mod settings;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod turn;
mod wire;

use crate::keychain::SecretStore;
use crate::pickle::{Latch, serial};
use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};
use session::Session;
pub(super) use settings::Settings;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use wire::ServiceType;

/// Waits before asking again for a VM that is still waking up. Tests move the clock instead
/// of sitting the wait out, so it still counts against the caller's deadline.
async fn wait_to_retry(secs: u64) {
    let wait = Duration::from_secs(secs);
    let over = tokio::time::Instant::now() + wait;
    #[cfg(test)]
    crate::testing::leap(wait);
    tokio::time::sleep_until(over).await;
}

pub(super) struct Muse {
    queue: Mutex<Session>,
    latch: Latch,
}

impl Muse {
    pub fn new(settings: Settings, store: Arc<dyn SecretStore>, home: &std::path::Path) -> Self {
        Self {
            queue: Mutex::new(Session::new(settings, store, home)),
            latch: Latch::default(),
        }
    }
}

#[async_trait]
impl Provider for Muse {
    fn id(&self) -> &str {
        "muse"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: true,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        let mut events = budget::TaskEvents::new(&sink);
        let mut session = serial(&self.queue, |event| events.emit(event)).await?;
        if let Some(reason) = self.latch.reason() {
            return Err(ProviderError::Blocked {
                reason: format!("not sent: {reason}"),
            });
        }
        let outcome = turn::run(&mut session, &task.prompt, &mut events).await;
        if outcome.is_err() {
            session.invalidate();
        }
        if let Err(
            ProviderError::Blocked { reason } | ProviderError::BlockedWithNote { reason, .. },
        ) = &outcome
        {
            self.latch.raise(reason);
        }
        // The latch already stops the next task, so it need not wait for the ledger.
        drop(session);
        if let Some(gap) = events.gap.take() {
            return Err(gap.block(&mut events).await);
        }
        outcome
    }

    fn route_enabled(&self) {
        self.latch.clear();
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{kind}: {message}")]
pub(super) struct MuseError {
    pub kind: &'static str,
    message: String,
}

impl MuseError {
    fn login() -> Self {
        Self::new("login_required", "run `nunchi login muse`")
    }

    fn new(kind: &'static str, message: &str) -> Self {
        Self {
            kind,
            message: crate::pickle::scrub(message),
        }
    }
}

#[derive(Clone, Copy)]
struct Route {
    service: ServiceType,
    verb: &'static str,
    path: &'static str,
}

mod routes {
    use super::{Route, ServiceType};

    pub const CHAT_STREAM: Route = Route {
        service: ServiceType::Daemon,
        verb: "POST",
        path: "/chat/stream",
    };
    pub const CHAT_HISTORY: Route = Route {
        service: ServiceType::Daemon,
        verb: "GET",
        path: "/chat/history",
    };
    pub const APPROVALS: Route = Route {
        service: ServiceType::Sentinel,
        verb: "GET",
        path: "/approvals",
    };
}

fn encode_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}
