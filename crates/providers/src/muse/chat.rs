//! Ported from oheasy `rust/src/muse_cli.rs` (history, classify, send, poll,
//! resources) at 4017930. MIT License, Copyright (c) 2026 fivetaku.
//! See THIRD_PARTY_NOTICES.md.

use nunchi_core::provider::{ProviderError, ProviderEvent, StateStore};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::budget::{ReplyBudget, TaskEvents};
use super::routes::{CHAT_HISTORY, CHAT_STREAM};
use super::rpc::Rpc;
use super::{MuseError, refusal};
use crate::pickle::unstored;

type Events = Vec<(u64, Value)>;

async fn history(rpc: &mut Rpc<'_>, limit: u8) -> Result<Events, MuseError> {
    let mut response = rpc
        .call(CHAT_HISTORY, &format!("?limit={limit}"), &[])
        .await?;
    let invalid = || MuseError::new("protocol", "unreadable chat history");
    let body = if response.get("result").is_some() {
        &mut response["result"]
    } else {
        &mut response
    };
    let Some(Value::Array(items)) = body.get_mut("chat_events").map(Value::take) else {
        return Err(invalid());
    };
    let mut events = items
        .into_iter()
        .map(|item| {
            let seq = item["seq"].as_u64().ok_or_else(invalid)?;
            Ok((seq, item))
        })
        .collect::<Result<Events, MuseError>>()?;
    events.sort_by_key(|(seq, _)| *seq);
    Ok(events)
}

async fn node_id(state: &StateStore) -> Result<String, ProviderError> {
    if let Some(node) = state.get("node_id").await? {
        return Ok(node);
    }
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| ProviderError::Failed("node id unavailable".into()))?;
    let node = format!("{:016x}", u64::from_be_bytes(bytes));
    state.set("node_id", &node).await?;
    Ok(node)
}

fn field<'a>(event: &'a Value, key: &str) -> Option<&'a Value> {
    [&event["payload"], event]
        .into_iter()
        .find_map(|v| v.get(key).filter(|v| !v.is_null()))
}

fn text(rpc: &Rpc<'_>, event: &Value) -> String {
    rpc.text(
        field(event, "display_text")
            .and_then(Value::as_str)
            .or_else(|| event["payload"]["content"].as_str())
            .unwrap_or_default(),
    )
}

fn files<'a>(rpc: &'a Rpc<'_>, event: &'a Value) -> impl Iterator<Item = String> + 'a {
    field(event, "resources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] != "citation")
        .filter_map(|r| r["uri"].as_str())
        .filter_map(move |uri| {
            let path = uri.strip_prefix("sandbox://workspace/")?;
            if path.contains('\\')
                || path.chars().any(char::is_control)
                || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return None;
            }
            Some(rpc.text(uri))
        })
}

enum Message {
    User,
    Push,
    Streaming,
    Complete,
    Other,
}

fn classify(event: &Value) -> Message {
    let id = field(event, "message_id");
    match event["event_name"].as_str() {
        Some("message.user") => Message::User,
        Some("message.assistant") if id.is_some() && id == field(event, "reply_to_message_id") => {
            Message::Push
        }
        Some("message.assistant") => match field(event, "status") {
            None => Message::Streaming,
            Some(Value::String(s)) if s.is_empty() => Message::Streaming,
            Some(_) => Message::Complete,
        },
        _ => Message::Other,
    }
}

pub struct Chat {
    // The baseline owns attribution; the cursor only acknowledges finished events.
    baseline: u64,
    cursor_key: String,
    cursor: u64,
    sent: Option<Value>,
    budget: ReplyBudget,
    streaming: bool,
    pub changed: Instant,
}

impl Chat {
    pub async fn send(
        rpc: &mut Rpc<'_>,
        prompt: &str,
        sink: &mut TaskEvents<'_>,
    ) -> Result<Self, ProviderError> {
        let state = sink.hub.state();
        let (cursor_key, previous) = rpc.tokens.vm_state(state, "cursor").await?;
        let previous = previous
            .map(|s| s.parse::<u64>())
            .transpose()
            .map_err(|_| ProviderError::Failed("unreadable Muse cursor".into()))?;
        let mut events = history(rpc, 1).await?;
        let mut base = events.last().map_or(0, |e| e.0);
        if let Some(after) = previous {
            if base < after {
                return Err(ProviderError::Failed("Muse history moved backwards".into()));
            }
            events.retain(|(seq, _)| *seq > after);
        }
        check_pushes(&events, state, &cursor_key)?;
        let mut missed = false;
        if let Some(after) = previous
            && base > after.saturating_add(1)
        {
            events = history(rpc, 30).await?;
            base = base.max(events.last().map_or(0, |e| e.0));
            missed = starts_after(&events, after);
            events.retain(|(seq, _)| *seq > after);
            check_pushes(&events, state, &cursor_key)?;
        }
        let mut cursor = previous.unwrap_or(base);
        if previous.is_some() {
            let mut before = 0;
            for (seq, event) in events {
                match classify(&event) {
                    Message::Complete | Message::Push => before += 1,
                    Message::Streaming => break,
                    Message::User | Message::Other => {}
                }
                cursor = seq;
            }
            if let Some(event) = unstored(before, missed) {
                sink.emit(event)?;
            }
        }
        state.set(&cursor_key, &cursor.to_string()).await?;
        let node = node_id(state).await?;
        let body =
            json!({"items":[{"type":"text","text":prompt}],"node_id":node,"capabilities":{}});
        let ack = rpc
            .call(CHAT_STREAM, "", body.to_string().as_bytes())
            .await?;
        sink.emit(ProviderEvent::Delivered)?;
        Ok(Self {
            baseline: base,
            cursor_key,
            cursor,
            sent: field(&ack, "message_id")
                .or_else(|| field(&ack["result"], "message_id"))
                .cloned(),
            budget: ReplyBudget::default(),
            streaming: false,
            changed: Instant::now(),
        })
    }

    pub async fn poll(
        &mut self,
        rpc: &mut Rpc<'_>,
        sink: &mut TaskEvents<'_>,
    ) -> Result<(), ProviderError> {
        let mut events = history(rpc, 30).await?;
        let missed = starts_after(&events, self.cursor);
        events.retain(|(seq, _)| *seq > self.cursor);
        check_pushes(&events, sink.hub.state(), &self.cursor_key)?;
        let start = self.cursor;
        let mut before = 0;
        for (seq, event) in events {
            self.changed = Instant::now();
            self.streaming = false;
            match classify(&event) {
                Message::Streaming => {
                    self.streaming = true;
                    break;
                }
                Message::User if seq <= self.baseline => {}
                Message::User => {
                    if self.sent.is_none() || self.sent.as_ref() != field(&event, "message_id") {
                        sink.emit(ProviderEvent::Progress(format!(
                            "[앱에서 보낸 글] {}",
                            text(rpc, &event)
                        )))?;
                    }
                }
                Message::Complete | Message::Push if seq <= self.baseline => before += 1,
                Message::Push => sink.emit(ProviderEvent::Progress(text(rpc, &event)))?,
                Message::Complete => {
                    self.budget.append(text(rpc, &event), files(rpc, &event))?;
                }
                Message::Other => {}
            }
            self.cursor = seq;
        }
        if let Some(event) = unstored(before, missed) {
            sink.emit(event)?;
        }
        if self.cursor != start {
            sink.hub
                .state()
                .set(&self.cursor_key, &self.cursor.to_string())
                .await?;
        }
        Ok(())
    }

    pub fn reply(&self) -> Option<String> {
        if self.streaming {
            return None;
        }
        self.budget.reply()
    }
}

/// Whether the fetched window begins past `cursor`, so events in between may be missing.
fn starts_after(events: &Events, cursor: u64) -> bool {
    events
        .first()
        .is_some_and(|(seq, _)| *seq > cursor.saturating_add(1))
}

fn check_pushes(events: &Events, state: &StateStore, key: &str) -> Result<(), ProviderError> {
    for (seq, event) in events {
        if matches!(classify(event), Message::Push)
            && let Some(word) = refusal::signal(event)
        {
            return Err(state.block_at(word, key, seq.to_string()));
        }
    }
    Ok(())
}
