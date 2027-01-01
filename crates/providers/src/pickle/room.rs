//! The Pickle chat room: discovery, the delta cursor and message normalisation.
//! Room id, cursor and card states persist in the agent's provider state.
//!
//! Ported from oheasy `rust/src/core.rs` (`room`, `poll_inner`, `normalize`,
//! `int_or_null`) at commit 90356628 (MIT License, Copyright (c) 2026 fivetaku);
//! see THIRD_PARTY_NOTICES.md.

use nunchi_core::model::ApprovalOutcome;
use nunchi_core::provider::{ApprovalRequest, ProviderError, StateStore};
use reqwest::Method;
use serde_json::{Value, json};

use super::Latch;
use super::api::suspension_word;
use super::cards::{self, Card};
use super::session::Session;
use super::text::{clean, untrusted};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    /// A user message: our own prompt echoed back, or one typed in the app.
    Sent(String),
    Progress(String),
    Reply(String),
    Card(Card),
}

#[derive(Debug, Default)]
pub(crate) struct Delta {
    pub(crate) entries: Vec<Entry>,
    /// Card key and its latest state, e.g. `answered`.
    pub(crate) card_states: Vec<(String, String)>,
    /// Stored pending cards that this delta closed, including ones from earlier tasks.
    pub(crate) closed: Vec<(String, ApprovalOutcome)>,
    /// The word of a room notice that signalled a suspension or restriction. The notice
    /// itself is not an entry; the caller emits the rest of the delta, then stops.
    pub(crate) suspended: Option<String>,
}

impl Delta {
    /// The block a suspension notice in this delta calls for.
    pub(crate) fn block(&self) -> Option<ProviderError> {
        self.suspended.as_ref().map(|word| ProviderError::Blocked {
            reason: block_reason(word).into(),
        })
    }
}

fn block_reason(word: &str) -> String {
    format!("a Pickle room notice signalled a suspension or restriction (`{word}`)")
}

const ROOM: &str = "room";
const CURSOR: &str = "cursor";

pub(crate) struct Room<'a> {
    session: &'a Session,
    state: &'a StateStore,
    latch: &'a Latch,
    id: String,
}

impl<'a> Room<'a> {
    /// Finds the character room (cached) and makes sure a cursor exists. A new cursor
    /// starts at the head, so past conversation is never fetched.
    pub(crate) async fn open(
        session: &'a Session,
        state: &'a StateStore,
        latch: &'a Latch,
    ) -> Result<Self, ProviderError> {
        let id = match state.get(ROOM).await? {
            Some(id) => id,
            None => {
                let sync = session.call(Method::GET, "/api/sync", None).await?;
                let id = character_room(&sync).ok_or_else(|| {
                    ProviderError::Failed("Pickle sync returned no character room".into())
                })?;
                state.set(ROOM, &id).await?;
                id
            }
        };
        let room = Self {
            session,
            state,
            latch,
            id,
        };
        if state.get(CURSOR).await?.is_none() {
            let path = format!("/api/rooms/{}/history/delta?after_seq=0&limit=1", room.id);
            let head = session.call(Method::GET, &path, None).await?;
            let seq = integer(head.get("head_seq")).unwrap_or(0);
            state.set(CURSOR, &seq.to_string()).await?;
        }
        Ok(room)
    }

    pub(crate) async fn post(&self, text: &str) -> Result<(), ProviderError> {
        let body = json!({ "text": text, "client_msg_id": uuid::Uuid::now_v7().to_string() });
        let path = format!("/api/rooms/{}/messages", self.id);
        self.session.call(Method::POST, &path, Some(&body)).await?;
        Ok(())
    }

    /// Messages after the cursor; stores the cards, then advances the cursor, so a card
    /// is never left behind a stored cursor. A room notice that signals a suspension or
    /// restriction is not a reply but `Delta::suspended`; the rest of the delta is kept,
    /// since the stored cursor never fetches it again.
    pub(crate) async fn fetch(&self) -> Result<Delta, ProviderError> {
        let after = self.state.get(CURSOR).await?.unwrap_or_else(|| "0".into());
        let path = format!("/api/rooms/{}/history/delta?after_seq={after}", self.id);
        let delta = self.session.call(Method::GET, &path, None).await?;
        let items = delta
            .get("items")
            .or_else(|| delta.get("messages"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let next = integer(delta.get("next_after"))
            .filter(|&next| next != 0)
            .or_else(|| items.last().and_then(|item| integer(item.get("seq"))));
        let mut suspended = None;
        let entries: Vec<Entry> = items
            .iter()
            .filter_map(|item| match suspension_notice(item) {
                Some(word) => {
                    suspended.get_or_insert(word);
                    None
                }
                None => normalize(item),
            })
            .collect();
        if let Some(word) = &suspended {
            // The caller returns the block only after the cards and the cursor are stored, or fails
            // on the way. Neither may let the next task out.
            let reason = block_reason(word);
            self.latch.raise(&reason);
            self.state.block_found(&reason);
        }
        let card_states = cards::states(&delta);
        let opened = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Card(card) => Some(card),
                Entry::Sent(_) | Entry::Progress(_) | Entry::Reply(_) => None,
            })
            .collect();
        let closed = cards::remember(self.state, opened, &card_states).await?;
        if let (Some(next), false) = (next, items.is_empty()) {
            self.state.set(CURSOR, &next.to_string()).await?;
        }
        Ok(Delta {
            entries,
            card_states,
            closed,
            suspended,
        })
    }

    /// A card still open in the app, seen in this or any earlier fetch.
    pub(crate) async fn open_card(&self) -> Result<Option<ApprovalRequest>, ProviderError> {
        cards::pending(self.state).await
    }
}

fn suspension_notice(item: &Value) -> Option<String> {
    suspension_word(text_of(item, "notice")).map(str::to_owned)
}

/// Only a `character` room; another room, such as a DM, is never a fallback.
fn character_room(sync: &Value) -> Option<String> {
    let room = sync
        .get("rooms")?
        .as_array()?
        .iter()
        .find(|room| room.get("kind").and_then(Value::as_str) == Some("character"))?;
    let id = room.get("room_id").or_else(|| room.get("id"))?;
    let id = id
        .as_str()
        .map(str::to_owned)
        .or_else(|| id.as_i64().map(|n| n.to_string()))?;
    id.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        .then_some(id)
}

pub(crate) fn integer(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub(crate) fn text_of<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn normalize(item: &Value) -> Option<Entry> {
    let entry = match text_of(item, "role") {
        "agent_request" => Entry::Card(cards::parse(item)?),
        "subagent" => {
            let title = text_of(item, "title");
            let name = match title {
                "" => text_of(item, "path").rsplit('/').next().unwrap_or(""),
                title => title,
            };
            Entry::Progress(untrusted(&format!("작업 위임: {name}")))
        }
        "user" => Entry::Sent(clean(text_of(item, "text"))),
        _ => {
            let text = untrusted(text_of(item, "text"));
            match (text.is_empty(), text_of(item, "notice")) {
                (false, _) => Entry::Reply(text),
                (true, "") => return None,
                (true, notice) => Entry::Reply(untrusted(&format!("[공지] {notice}"))),
            }
        }
    };
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_core::model::ApprovalKind;

    #[test]
    fn normalize_maps_roles_to_entries() {
        let card = normalize(
            &json!({"seq": "5", "role": "agent_request", "state": "pending",
            "request": {"kind": "choice", "question": "고르세요", "options": [{"label": "1. 짜장"}, {"label": "2) 짬뽕"}]}}),
        );
        assert_eq!(
            card,
            Some(Entry::Card(Card {
                key: "5".into(),
                kind: ApprovalKind::Choice,
                question: "고르세요".into(),
                options: vec!["짜장".into(), "짬뽕".into()],
                open: true,
            }))
        );
        let unkeyed =
            normalize(&json!({"id": "x\n1\tpickle", "role": "agent_request", "request": {}}));
        assert!(
            matches!(&unkeyed, Some(Entry::Card(card)) if card.open && card.key.starts_with("h-")),
            "{unkeyed:?}"
        );
        assert_eq!(
            normalize(&json!({"role": "subagent", "path": "a/b/검색"})),
            Some(Entry::Progress("작업 위임: 검색".into()))
        );
        assert_eq!(
            normalize(&json!({"role": "assistant", "text": "<bubble>답</bubble>"})),
            Some(Entry::Reply("답".into()))
        );
        assert_eq!(normalize(&json!({"role": "assistant", "text": ""})), None);
        assert_eq!(
            suspension_notice(&json!({"role": "system", "notice": "계정 이용이 제한되었습니다"}))
                .as_deref(),
            Some("제한")
        );
        assert_eq!(
            suspension_notice(&json!({"notice": "Your account is suspended"})).as_deref(),
            Some("suspend")
        );
        assert_eq!(
            suspension_notice(&json!({"notice": "새 기능이 나왔어요"})),
            None
        );
        assert_eq!(suspension_notice(&json!({"text": "차단"})), None);
        assert_eq!(integer(Some(&json!("<img>"))), None);
        assert_eq!(integer(Some(&json!(1.5))), None);
        assert_eq!(
            character_room(
                &json!({"rooms": [{"kind": "dm", "id": "x"}, {"kind": "character", "room_id": "r-1"}]})
            ),
            Some("r-1".into())
        );
        assert_eq!(
            character_room(&json!({"rooms": [{"kind": "character", "room_id": "../x"}]})),
            None
        );
    }
}
