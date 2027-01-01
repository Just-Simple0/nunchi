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
mod cards;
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
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};

use self::api::Api;
pub(crate) use self::cards::card_key;
use self::keychain::SecretStore;
use self::session::Session;
pub use self::settings::Settings;
pub(crate) use self::settings::{seconds, text as setting_text};
pub(crate) use self::text::scrub;
pub(crate) use self::text::untrusted;
pub(crate) use self::turn::{Seen, still_working, unstored};

pub struct Pickle {
    session: Session,
    settings: Settings,
    /// Pickle has one room and pairs replies with prompts only by order, so tasks run
    /// one at a time.
    queue: tokio::sync::Mutex<()>,
    latch: Latch,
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
            latch: Latch::default(),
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
        use crate::task_events::{Adapter, TaskEvents};
        let mut events = TaskEvents::new(&sink, Adapter::Pickle);
        let _turn = serial(&self.queue, |event| events.emit(event)).await?;
        if let Some(reason) = self.latch.reason() {
            return Err(ProviderError::Blocked {
                reason: format!("not sent: an earlier Pickle task hit a block signal ({reason})")
                    .into(),
            });
        }
        let outcome = turn::run(
            &self.session,
            &self.latch,
            &self.settings,
            task.prompt.raw(),
            &mut events,
        )
        .await;
        if let Err(ProviderError::Blocked { reason }) = &outcome {
            self.latch.raise(reason.raw());
        }
        outcome
    }

    fn route_enabled(&self) {
        self.latch.clear();
    }
}

/// The first block signal, held until a person re-enables the route. A task that passed
/// the hub's route check before the hub recorded the block still finds it here.
#[derive(Default)]
pub(crate) struct Latch(Mutex<Option<String>>);

impl Latch {
    pub(crate) fn reason(&self) -> Option<String> {
        self.lock().clone()
    }

    pub(crate) fn raise(&self, reason: &str) {
        self.lock().get_or_insert_with(|| reason.to_owned());
    }

    pub(crate) fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }
}

pub(crate) async fn serial<'a, T>(
    queue: &'a tokio::sync::Mutex<T>,
    emit: impl FnOnce(ProviderEvent) -> Result<(), ProviderError>,
) -> Result<tokio::sync::MutexGuard<'a, T>, ProviderError> {
    match queue.try_lock() {
        Ok(turn) => Ok(turn),
        Err(_) => {
            emit(ProviderEvent::Note("앞 작업 대기 중".into()))?;
            Ok(queue.lock().await)
        }
    }
}
