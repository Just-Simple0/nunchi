//! An assistant reached through its official Slack integration (transport `slack`).
//!
//! The adapter knows no assistant by name: the config says who writes its messages, how to call
//! it and in which channel. Each task is one new channel message, and only its thread is read.
//! Design and setup: docs/providers/slack.md.

mod blocks;
mod client;
mod failure;
pub(crate) mod login;
mod settings;
#[cfg(test)]
mod tests;
mod text;
mod thread;

pub(crate) use settings::{Settings, separate_channels};

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::time::{Instant, sleep, timeout_at};

use crate::keychain::{SecretStore, account, account_home};
use client::Client;
use text::Outgoing;
use thread::{Snapshot, Thread};

pub(crate) struct Slack {
    id: String,
    settings: Settings,
    store: Arc<dyn SecretStore>,
    home: PathBuf,
}

impl Slack {
    pub fn new(id: &str, settings: Settings, store: Arc<dyn SecretStore>, home: &Path) -> Self {
        Self {
            id: id.to_owned(),
            settings,
            store,
            home: home.to_owned(),
        }
    }

    async fn client(&self) -> Result<Client, ProviderError> {
        let (store, home, base) = (
            Arc::clone(&self.store),
            self.home.clone(),
            self.settings.base.clone(),
        );
        let token = tokio::task::spawn_blocking(move || {
            let account = token_account(&home, &base).map_err(|err| err.to_string())?;
            store.get(&account).map_err(|err| err.to_string())
        })
        .await
        .map_err(|_| ProviderError::Failed("cannot load the Slack bot token".into()))?
        .map_err(|err| ProviderError::Failed(err.into()))?
        .ok_or_else(|| {
            ProviderError::Failed(
                "no Slack bot token for this home: run `nunchi login slack`".into(),
            )
        })?;
        Client::new(&self.settings.base, token)
    }
}

/// One bot token per home, shared by every assistant on Slack. A loopback test server has its own.
fn token_account(home: &Path, base: &reqwest::Url) -> std::io::Result<String> {
    let (_, suffix) = account_home(home)?;
    Ok(account("slack-bot", base, client::PRODUCTION) + &suffix)
}

/// Reads the thread until the answer is complete or `deadline` passes.
async fn follow<F, Fut>(
    settings: &Settings,
    deadline: Instant,
    mut thread: Thread,
    sink: &EventSink,
    mut read: F,
) -> Result<(), ProviderError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Snapshot, ProviderError>>,
{
    loop {
        let next = async {
            sleep(settings.poll).await;
            read().await
        };
        let snapshot =
            match timeout_at(deadline, next).await {
                Ok(Ok(snapshot)) => snapshot,
                stopped => {
                    let answered = !thread.is_empty();
                    for text in thread.flush() {
                        sink.emit(ProviderEvent::Progress(text.into()))?;
                    }
                    return Err(match stopped {
                    Ok(Err(ProviderError::Failed(why))) => ProviderError::Failed(format!(
                        "{}; the task is already in Slack, so check its thread before sending \
                         it again", why.raw()
                    ).into()),
                    Ok(Err(error)) => error,
                    _ => expired(settings, answered),
                });
                }
            };
        let update = thread.update(Instant::now(), snapshot);
        for text in update.progress {
            sink.emit(ProviderEvent::Progress(text.into()))?;
        }
        if let Some(reply) = update.reply {
            if reply.is_empty() {
                return Err(ProviderError::Failed(
                    "the assistant finished without any text; check the Slack thread".into(),
                ));
            }
            return sink.emit(ProviderEvent::Reply(reply.into()));
        }
    }
}

fn expired(settings: &Settings, answered: bool) -> ProviderError {
    let what = if answered {
        "the answer did not finish"
    } else {
        "no answer in Slack"
    };
    ProviderError::Failed(
        format!(
            "{what} within {} seconds; check the Slack channel before sending the task again",
            settings.max_wait.as_secs_f64()
        )
        .into(),
    )
}

#[async_trait]
impl Provider for Slack {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Slack,
            // A name in plain text notifies nobody; the assistant finds it on its next check.
            wakeable: self.settings.call.is_none(),
            files: false,
            approvals: false,
        }
    }

    fn task_limit(&self) -> Option<nunchi_core::provider::TaskLimit> {
        Some(text::limit(&self.settings.address()))
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        let settings = &self.settings;
        let deadline = Instant::now() + settings.max_wait;
        let message = Outgoing::new(&settings.address(), task.prompt.raw())?;
        let post = async {
            let client = self.client().await?;
            let ts = client.post(&settings.channel, &message.text).await?;
            Ok::<_, ProviderError>((client, ts))
        };
        let (client, ts) = timeout_at(deadline, post)
            .await
            .map_err(|_| expired(settings, false))??;
        sink.emit(ProviderEvent::Delivered)?;
        let thread = Thread::new(message.marker, settings.quiet);
        follow(settings, deadline, thread, &sink, || {
            client.thread(settings, &ts)
        })
        .await
    }
}
