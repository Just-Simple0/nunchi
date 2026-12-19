//! Pickle through its private app API (transport `private`).
//!
//! **Terms of service risk:** Pickle's terms (art. 8) forbid accessing the service from
//! outside its app. This adapter uses the private app API at the account owner's risk,
//! so it is registered only when `config.toml` opts in with
//! `[agents.pickle] transport = "private"`. Any suspension, warning or restriction
//! signal turns the route off until a person runs `nunchi route enable pickle`.
//!
//! Protocol facts come from oheasy (MIT, commit 90356628), which took part of them from
//! junhoyeo/openpickle (MIT); see THIRD_PARTY_NOTICES.md. Design: docs/providers/pickle.md.

mod api;
mod handler;
mod kakao;
pub mod keychain;
pub mod login;
mod room;
mod session;
mod settings;
mod text;
mod turn;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};

use self::api::Api;
use self::keychain::SecretStore;
use self::session::Session;
pub use self::settings::Settings;

pub struct Pickle {
    session: Session,
    settings: Settings,
    /// Pickle has one room and pairs replies with prompts only by order, so tasks run
    /// one at a time.
    queue: tokio::sync::Mutex<()>,
    suspension: Suspension,
}

impl Pickle {
    pub fn new(
        settings: Settings,
        store: Arc<dyn SecretStore>,
        home: &Path,
    ) -> Result<Self, nunchi_core::Error> {
        let api = Api::new(&settings).map_err(|err| nunchi_core::Error::Config(err.to_string()))?;
        Ok(Self {
            session: Session::new(api, store, home),
            settings,
            queue: tokio::sync::Mutex::new(()),
            suspension: Suspension::default(),
        })
    }
}

#[async_trait]
impl Provider for Pickle {
    fn id(&self) -> &str {
        "pickle"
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
        let generation = self.suspension.generation();
        let _turn = match self.queue.try_lock() {
            Ok(turn) => turn,
            Err(_) => {
                sink.emit(ProviderEvent::Progress("앞 작업 대기 중".into()))?;
                self.queue.lock().await
            }
        };
        if let Some(reason) = self.suspension.raised_since(generation) {
            return Err(ProviderError::Failed(format!(
                "not sent: an earlier Pickle task hit a suspension signal ({reason})"
            )));
        }
        let outcome = turn::run(&self.session, &self.settings, &task.prompt, &sink).await;
        if let Err(ProviderError::Blocked { reason }) = &outcome {
            self.suspension.raise(reason);
        }
        outcome
    }
}

/// Counts suspension signals so tasks queued before one fail without sending, while
/// tasks submitted after a person re-enables the route go through.
#[derive(Default)]
struct Suspension {
    generation: AtomicU64,
    reason: Mutex<String>,
}

impl Suspension {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn raise(&self, reason: &str) {
        *self.reason.lock().unwrap_or_else(|err| err.into_inner()) = reason.to_owned();
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn raised_since(&self, generation: u64) -> Option<String> {
        (self.generation() != generation).then(|| {
            self.reason
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_tasks_see_a_suspension_but_later_ones_do_not() {
        let suspension = Suspension::default();
        let queued = suspension.generation();
        suspension.raise("account_suspended");
        assert_eq!(
            suspension.raised_since(queued).as_deref(),
            Some("account_suspended")
        );
        assert_eq!(suspension.raised_since(suspension.generation()), None);
    }
}
