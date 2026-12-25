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

const MAY_MISS: &str = "앞선 일부 메시지는 nunchi가 확인하지 못했을 수 있어. \
    Muse 앱에 경고가 없는지 확인해 줘.";
const MAYBE_SENT: &str = "the task may have been sent; check the Muse app before sending it again";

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

/// Adds the events of another read. A message can differ between two reads, and a warning in
/// either has to count.
fn merge(events: &mut Events, mut other: Events) {
    events.append(&mut other);
    events.sort_by_key(|(seq, event)| (*seq, warns(event).is_none()));
    events.dedup_by_key(|(seq, _)| *seq);
}

/// Reads the events after `cursor`, of which `newest` are already known, and whether the read
/// reached back to it. If the usual window does not, one larger read is tried. Muse may refuse
/// that size, so only a refusal of the account fails here.
async fn since(
    rpc: &mut Rpc<'_>,
    cursor: u64,
    newest: Events,
    sink: &mut TaskEvents<'_>,
) -> Result<(Events, bool), ProviderError> {
    let mut events = match history(rpc, 30).await {
        Ok(events) => events,
        Err(err) => return Err(or_warning(&newest, err.into())),
    };
    merge(&mut events, newest);
    let mut reached = !starts_after(&events, cursor);
    events.retain(|(seq, _)| *seq > cursor);
    if !reached {
        match history(rpc, 100).await {
            Ok(mut wide) => {
                // An empty reply says nothing about the span.
                reached = !wide.is_empty() && !starts_after(&wide, cursor);
                wide.retain(|(seq, _)| *seq > cursor);
                merge(&mut events, wide);
            }
            Err(err) if err.block_reason().is_some() => {
                return Err(or_warning(&events, err.into()));
            }
            Err(err) => {
                tracing::debug!(%err, "larger Muse history read failed");
                if let Err(err) = rpc.reconnect(sink).await {
                    return Err(or_warning(&events, err));
                }
            }
        }
    }
    Ok((events, reached))
}

/// A warning already read outranks the failure to read more. The cursor stays, so the events
/// before the warning are still checked later.
fn or_warning(events: &Events, err: ProviderError) -> ProviderError {
    match warning(events) {
        Some((_, word)) => ProviderError::Blocked {
            reason: word.into(),
        },
        None => err,
    }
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
    /// Everything up to here was read, or its absence was noted.
    read: u64,
    pub changed: Instant,
}

impl Chat {
    pub async fn send(
        rpc: &mut Rpc<'_>,
        prompt: &str,
        sink: &mut TaskEvents<'_>,
    ) -> Result<Self, ProviderError> {
        let state = sink.hub.state();
        let (cursor_key, previous) = rpc.session.tokens()?.vm_state(state, "cursor").await?;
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
        let mut reached = true;
        if let Some(after) = previous
            && base > after.saturating_add(1)
        {
            (events, reached) = since(rpc, after, events, sink).await?;
            base = base.max(events.last().map_or(0, |e| e.0));
        }
        check_pushes(&events, sink, &cursor_key, !reached)?;
        let mut cursor = previous.unwrap_or(base);
        let mut note = None;
        if previous.is_some() {
            if !reached {
                cursor = before_first(&events, cursor);
            }
            let mut before = 0;
            for (seq, event) in events {
                match classify(&event) {
                    Message::Complete | Message::Push => before += 1,
                    Message::Streaming => break,
                    Message::User | Message::Other => {}
                }
                cursor = seq;
            }
            note = notice(before, !reached, !reached);
        }
        advance(sink, &cursor_key, cursor, note).await?;
        let node = node_id(state).await?;
        let body =
            json!({"items":[{"type":"text","text":prompt}],"node_id":node,"capabilities":{}});
        let posted = rpc.call(CHAT_STREAM, "", body.to_string().as_bytes()).await;
        let ack = match posted {
            Ok(ack) => ack,
            Err(err) if rpc.gateway.written => return Err(maybe_sent(err)),
            Err(err) => return Err(err.into()),
        };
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
            read: base,
            changed: Instant::now(),
        })
    }

    pub async fn poll(
        &mut self,
        rpc: &mut Rpc<'_>,
        sink: &mut TaskEvents<'_>,
    ) -> Result<(), ProviderError> {
        let (events, reached) = since(rpc, self.cursor, Vec::new(), sink).await?;
        // The window can also slide past an unfinished message that was read before.
        let missed = !reached && starts_after(&events, self.read);
        check_pushes(&events, sink, &self.cursor_key, missed)?;
        let start = self.cursor;
        if !reached {
            self.cursor = before_first(&events, start);
        }
        self.read = self.read.max(events.last().map_or(0, |e| e.0));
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
        // Whatever there is to note also moved the cursor.
        if self.cursor != start {
            let note = notice(before, !reached, missed);
            advance(sink, &self.cursor_key, self.cursor, note).await?;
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

/// Stores the cursor together with the note about what it moves past, so that a note that could
/// not be recorded is due again.
async fn advance(
    sink: &mut TaskEvents<'_>,
    key: &str,
    cursor: u64,
    note: Option<ProviderEvent>,
) -> Result<(), ProviderError> {
    let cursor = cursor.to_string();
    match note {
        Some(event) => sink.emit_with_state(event, key, &cursor).await,
        None => sink.hub.state().set(key, &cursor).await,
    }
}

/// The account warning in a message Muse pushed.
fn warns(event: &Value) -> Option<&'static str> {
    matches!(classify(event), Message::Push)
        .then(|| refusal::signal(event))
        .flatten()
}

fn warning(events: &Events) -> Option<(u64, &'static str)> {
    events
        .iter()
        .find_map(|(seq, event)| Some((*seq, warns(event)?)))
}

/// The cursor that leaves the unread events before `events` behind.
fn before_first(events: &Events, cursor: u64) -> u64 {
    events.first().map_or(cursor, |(seq, _)| seq - 1)
}

/// A warning found after events that nunchi may not have read.
pub struct WarningAfterGap {
    word: &'static str,
    key: String,
    seq: u64,
    note: ProviderEvent,
}

impl WarningAfterGap {
    /// Notes the gap and moves the cursor up to the warning, which only the recorded block
    /// moves past. If that is refused the route is still blocked, and the cursor stays.
    pub async fn block(self, sink: &mut TaskEvents<'_>) -> ProviderError {
        let Self {
            word,
            key,
            seq,
            note,
        } = self;
        match advance(sink, &key, seq - 1, Some(note)).await {
            Ok(()) => sink.hub.state().block_at(word, &key, seq.to_string()),
            Err(_) => ProviderError::Blocked {
                reason: word.into(),
            },
        }
    }
}

/// Fails with a block at the oldest warning. Events `missed` before it are left to be noted in
/// [`TaskEvents::gap`]: waiting for the ledger here could run into the task's deadline, which
/// would drop the block.
fn check_pushes(
    events: &Events,
    sink: &mut TaskEvents<'_>,
    key: &str,
    missed: bool,
) -> Result<(), ProviderError> {
    let Some((seq, word)) = warning(events) else {
        return Ok(());
    };
    if let Some(note) = notice(0, false, missed) {
        sink.gap = Some(WarningAfterGap {
            word,
            key: key.into(),
            seq,
            note,
        });
        return Err(ProviderError::Blocked {
            reason: word.into(),
        });
    }
    Err(sink.hub.state().block_at(word, key, seq.to_string()))
}

/// What the task records about messages from before it, without their content: how many there
/// were, and whether earlier ones may have been `missed`. Skipped numbers look the same as
/// missed events.
fn notice(count: usize, at_least: bool, missed: bool) -> Option<ProviderEvent> {
    match unstored(count, at_least) {
        Some(ProviderEvent::Progress(text)) if missed => {
            Some(ProviderEvent::Progress(format!("{text} {MAY_MISS}")))
        }
        None if missed => Some(ProviderEvent::Progress(format!(
            "[저장하지 않은 메시지] {MAY_MISS}"
        ))),
        event => event,
    }
}

/// Adds [`MAYBE_SENT`] to what the task fails with.
fn maybe_sent(err: MuseError) -> ProviderError {
    match ProviderError::from(err) {
        ProviderError::Blocked { reason } => ProviderError::BlockedWithNote {
            reason,
            note: MAYBE_SENT,
        },
        err => ProviderError::Failed(format!("{err}; {MAYBE_SENT}")),
    }
}
