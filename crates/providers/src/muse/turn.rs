//! A single serialized turn. Never leave a background poller after timeout.
use nunchi_core::provider::{ProviderError, ProviderEvent};
use tokio::time::{Instant, sleep_until, timeout_at};

use super::{approvals::Approvals, budget::TaskEvents, chat::Chat, session::Session};

pub async fn run(
    session: &mut Session,
    prompt: &str,
    sink: &mut TaskEvents<'_>,
) -> Result<(), ProviderError> {
    let mut credentials = super::session::TurnCredentials::default();
    let mut rpc = session.rpc(sink, &mut credentials).await?;
    let mut cards = Approvals::baseline(&mut rpc, sink).await?;
    let mut chat = Chat::send(&mut rpc, prompt, sink).await?;
    drop(rpc);
    let mut next_chat = chat.changed + session.settings.poll;
    let mut next_cards = chat.changed + session.settings.approvals;
    let mut deadline = chat.changed + session.settings.max_wait;
    loop {
        let expires = cards.deadline().unwrap_or(deadline);
        let quiet = session.settings.quiet;
        let ttl = session.settings.card_ttl;
        let result = timeout_at(expires, async {
            sleep_until(next_chat.min(next_cards)).await;
            let mut rpc = session.rpc(sink, &mut credentials).await?;
            let checked_chat = Instant::now() >= next_chat;
            if checked_chat {
                chat.poll(&mut rpc, sink).await?;
            }
            let reply = (checked_chat && chat.changed.elapsed() >= quiet)
                .then(|| chat.reply())
                .flatten();
            let checked_cards = Instant::now() >= next_cards || reply.is_some();
            let changed = checked_cards && cards.poll(&mut rpc, sink, ttl).await?;
            Ok::<_, ProviderError>((checked_chat, checked_cards, changed, reply))
        })
        .await;
        let Ok(result) = result else {
            return cards.timeout(sink);
        };
        let (checked_chat, checked_cards, changed, reply) = result?;
        let now = Instant::now();
        if checked_chat {
            next_chat = now + session.settings.poll;
        }
        if checked_cards {
            next_cards = now + session.settings.approvals;
        }
        if changed {
            chat.changed = now;
            deadline = now + session.settings.max_wait;
        } else if let Some(reply) = reply
            && cards.deadline().is_none()
        {
            return sink.emit(ProviderEvent::Reply(reply.into()));
        }
    }
}
