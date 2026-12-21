//! Ported from oheasy `rust/src/muse_cli.rs` (history, classify, send, poll,
//! resources) at 4017930. MIT License, Copyright (c) 2026 fivetaku.
//! See THIRD_PARTY_NOTICES.md.

use nunchi_core::provider::{EventSink, ProviderError, ProviderEvent, StateStore};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::routes::{CHAT_HISTORY, CHAT_STREAM};
use super::rpc::Rpc;
use super::{MuseError, refusal};
use crate::pickle::{Seen, still_working};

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

fn files(rpc: &Rpc<'_>, event: &Value) -> Vec<String> {
    field(event, "resources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] != "citation")
        .filter_map(|r| r["uri"].as_str())
        .filter_map(|uri| {
            let path = uri.strip_prefix("sandbox://workspace/")?;
            if path.contains('\\')
                || path.chars().any(char::is_control)
                || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return None;
            }
            Some(rpc.text(uri))
        })
        .collect()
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
    replies: Vec<Seen>,
    files: Vec<String>,
    streaming: bool,
    pub changed: Instant,
}

impl Chat {
    pub async fn send(
        rpc: &mut Rpc<'_>,
        prompt: &str,
        sink: &EventSink,
    ) -> Result<Self, ProviderError> {
        let state = sink.state();
        let cursor_key = format!("cursor:{}", rpc.tokens.access.vm);
        let previous = state
            .get(&cursor_key)
            .await?
            .map(|s| s.parse::<u64>())
            .transpose()
            .map_err(|_| ProviderError::Failed("unreadable Muse cursor".into()))?;
        let mut events = history(rpc, 1).await?;
        let mut base = events.last().map_or(0, |e| e.0);
        if let Some(after) = previous {
            if base < after {
                return Err(ProviderError::Failed("Muse history moved backwards".into()));
            }
            if base > after.saturating_add(1) {
                events = history(rpc, 30).await?;
                base = base.max(events.last().map_or(0, |e| e.0));
            }
            events.retain(|(seq, _)| *seq > after);
        }
        check_pushes(&events, state, &cursor_key).await?;
        let mut cursor = previous.unwrap_or(base);
        if previous.is_some() {
            for (seq, event) in events {
                match classify(&event) {
                    Message::Complete => late(rpc, &event, sink)?,
                    Message::Push => sink.emit(ProviderEvent::Progress(text(rpc, &event)))?,
                    Message::Streaming => break,
                    Message::User | Message::Other => {}
                }
                cursor = seq;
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
            replies: Vec::new(),
            files: Vec::new(),
            streaming: false,
            changed: Instant::now(),
        })
    }

    pub async fn poll(&mut self, rpc: &mut Rpc<'_>, sink: &EventSink) -> Result<(), ProviderError> {
        let mut events = history(rpc, 30).await?;
        events.retain(|(seq, _)| *seq > self.cursor);
        check_pushes(&events, sink.state(), &self.cursor_key).await?;
        let start = self.cursor;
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
                Message::Push => sink.emit(ProviderEvent::Progress(text(rpc, &event)))?,
                Message::Complete if seq <= self.baseline => late(rpc, &event, sink)?,
                Message::Complete => {
                    let answer = text(rpc, &event);
                    if !answer.is_empty() {
                        self.replies.push(Seen::Reply(answer));
                    }
                    self.files.extend(files(rpc, &event));
                }
                Message::Other => {}
            }
            self.cursor = seq;
        }
        if self.cursor != start {
            sink.state()
                .set(&self.cursor_key, &self.cursor.to_string())
                .await?;
        }
        Ok(())
    }

    pub fn reply(&self) -> Option<String> {
        if self.streaming || (self.files.is_empty() && still_working(&self.replies)) {
            return None;
        }
        let mut parts: Vec<_> = self
            .replies
            .iter()
            .filter_map(|seen| match seen {
                Seen::Reply(s) => Some(s.as_str()),
                Seen::Progress | Seen::Card => None,
            })
            .collect();
        let files = self.files.join("\n");
        if !files.is_empty() {
            parts.push(&files);
        }
        Some(parts.join("\n\n"))
    }
}

fn late(rpc: &Rpc<'_>, event: &Value, sink: &EventSink) -> Result<(), ProviderError> {
    let mut parts = vec![text(rpc, event)];
    parts.extend(files(rpc, event));
    sink.emit(ProviderEvent::Progress(format!(
        "[이전 작업의 늦은 답] {}",
        parts.join("\n")
    )))
}

async fn check_pushes(events: &Events, state: &StateStore, key: &str) -> Result<(), ProviderError> {
    for (seq, event) in events {
        if matches!(classify(event), Message::Push)
            && let Some(word) = refusal::signal(event)
        {
            // Never let a failed cursor write hide the block from the hub.
            if state.set(key, &seq.to_string()).await.is_err() {
                tracing::warn!("Muse block cursor was not persisted");
            }
            return Err(ProviderError::Blocked {
                reason: word.into(),
            });
        }
    }
    Ok(())
}
