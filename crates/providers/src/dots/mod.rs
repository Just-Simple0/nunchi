mod client;
mod keys;
mod settings;
#[cfg(test)]
mod tests;

pub use client::Subscription;
pub use keys::{KeyError, KeyKind, Keys, delete_key};
pub use settings::Settings;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::time::{sleep, timeout};

use crate::keychain::SecretStore;
use client::{Bridge, Content, DeliveryStatus, ReplyStatus, Status};

pub struct Dots {
    settings: Arc<Settings>,
    store: Arc<dyn SecretStore>,
    home: PathBuf,
}

impl Dots {
    pub fn new(settings: Settings, store: Arc<dyn SecretStore>, home: &Path) -> Self {
        Self {
            settings: Arc::new(settings),
            store,
            home: home.to_owned(),
        }
    }

    fn expired(&self) -> ProviderError {
        let seconds = self.settings.max_wait.as_secs();
        let unit = if seconds == 1 { "second" } else { "seconds" };
        ProviderError::Failed(format!("dots did not reply within {seconds} {unit}").into())
    }

    fn observe(
        &self,
        status: Status,
        delivered: &mut bool,
        sink: &EventSink,
    ) -> Result<(), ProviderError> {
        match status.delivery_status {
            Some(DeliveryStatus::Accepted) if !*delivered => {
                sink.emit(ProviderEvent::Delivered)?;
                *delivered = true;
            }
            Some(DeliveryStatus::Failed | DeliveryStatus::Cancelled)
                if status.superseded_by.is_none() =>
            {
                // Revocation can cancel replies without clearing the delivery error.
                if let Some(code) = status.error.filter(|code| !code.trim().is_empty()) {
                    let message = match code.as_str() {
                        "authorization_revoked"
                        | "subscription_removed"
                        | "subscription_expired"
                        | "webhook_http_410" => format!(
                            "{code}: reconnect the plugin and ask the dot to subscribe again"
                        ),
                        _ => code,
                    };
                    return Err(ProviderError::Failed(message.into()));
                }
                if !matches!(
                    status.reply_status,
                    Some(ReplyStatus::Cancelled | ReplyStatus::Expired)
                ) {
                    return Err(ProviderError::Failed("dots delivery failed".into()));
                }
            }
            _ => {}
        }
        match status.reply_status {
            Some(ReplyStatus::Expired) => Err(self.expired()),
            Some(ReplyStatus::Cancelled) if status.superseded_by.is_none() => {
                Err(ProviderError::Failed(
                    "dots request was cancelled: the subscription was removed or authorization revoked; reconnect the plugin and ask the dot to subscribe again".into(),
                ))
            }
            Some(ReplyStatus::Pending | ReplyStatus::Replied | ReplyStatus::Cancelled) | None => Ok(()),
        }
    }

    async fn bridge(&self) -> Result<Bridge<'_>, ProviderError> {
        let store = self.store.clone();
        let settings = self.settings.clone();
        let home = self.home.clone();
        let key =
            tokio::task::spawn_blocking(move || keys::api_key(store.as_ref(), &home, &settings))
                .await
                .map_err(|_| ProviderError::Failed("cannot load dots API key".into()))?
                .map_err(|e| ProviderError::Failed(e.to_string().into()))?;
        Bridge::new(&self.settings, key)
    }

    /// List active subscriptions without creating credentials or changing permissions.
    pub async fn subscriptions(&self) -> Result<Vec<Subscription>, ProviderError> {
        self.bridge().await?.subscriptions().await
    }

    async fn deliver(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        let bridge = self.bridge().await?;
        let saved = bridge.post(&task, &self.settings.channel).await?;
        let endpoint = Bridge::endpoint(&saved)?;
        let mut delivered = false;
        self.observe(saved.status, &mut delivered, &sink)?;
        let mut after = 0;
        loop {
            sleep(self.settings.poll).await;
            let status = bridge.status(&endpoint).await?;
            self.observe(status, &mut delivered, &sink)?;
            for message in bridge.responses(&endpoint, after).await? {
                if message.sequence <= after {
                    return Err(ProviderError::Failed("invalid dots-bridge sequence".into()));
                }
                after = message.sequence;
                match message.content {
                    Content::Progress { text } => {
                        sink.emit(ProviderEvent::Progress(text.into()))?
                    }
                    Content::Reply { text } => return sink.emit(ProviderEvent::Reply(text.into())),
                    Content::Cancel { superseded_by } => {
                        return Err(ProviderError::Failed(
                            format!("superseded by {superseded_by}").into(),
                        ));
                    }
                }
            }
        }
    }
}

#[async_trait]
impl Provider for Dots {
    fn id(&self) -> &str {
        "dots"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Official,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        if task.prompt.raw().chars().nth(16_000).is_some() {
            return Err(ProviderError::Failed(
                "dots prompt exceeds 16000 characters".into(),
            ));
        }
        timeout(self.settings.max_wait, self.deliver(task, sink))
            .await
            .map_err(|_| self.expired())?
    }
}
