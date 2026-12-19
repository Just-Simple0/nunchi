//! The Pickle chat room: discovery, the delta cursor and message normalisation.
//! Room id, cursor and card states persist in the agent's provider state.
//!
//! Ported from oheasy `rust/src/core.rs` (`room`, `poll_inner`, `normalize`,
//! `int_or_null`) at commit 90356628 (MIT License, Copyright (c) 2026 fivetaku);
//! see THIRD_PARTY_NOTICES.md.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use nunchi_core::model::ApprovalKind;
use nunchi_core::provider::{ProviderError, StateStore};
use regex::Regex;
use reqwest::Method;
use serde_json::{Value, json};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Card {
    pub(crate) key: String,
    pub(crate) kind: ApprovalKind,
    pub(crate) question: String,
    pub(crate) options: Vec<String>,
    pub(crate) open: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Delta {
    pub(crate) entries: Vec<Entry>,
    /// Card key and its latest state, e.g. `answered`.
    pub(crate) card_states: Vec<(String, String)>,
}

const ROOM: &str = "room";
const CURSOR: &str = "cursor";
const CARDS: &str = "cards";

pub(crate) struct Room<'a> {
    session: &'a Session,
    state: &'a StateStore,
    id: String,
}

impl<'a> Room<'a> {
    /// Finds the character room (cached) and makes sure a cursor exists. A new cursor
    /// starts at the head, so past conversation is never fetched.
    pub(crate) async fn open(
        session: &'a Session,
        state: &'a StateStore,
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
        let room = Self { session, state, id };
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

    /// Messages after the cursor; advances and stores the cursor and card states.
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
        if let (Some(next), false) = (next, items.is_empty()) {
            self.state.set(CURSOR, &next.to_string()).await?;
        }
        let card_states: Vec<(String, String)> = delta
            .get("card_states")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|card| {
                Some((
                    integer(card.get("seq"))?.to_string(),
                    card.get("state")?.as_str()?.to_owned(),
                ))
            })
            .collect();
        if !card_states.is_empty() {
            let mut known: BTreeMap<String, String> = self
                .state
                .get(CARDS)
                .await?
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            known.extend(card_states.iter().cloned());
            let raw = serde_json::to_string(&known).expect("card states serialise");
            self.state.set(CARDS, &raw).await?;
        }
        Ok(Delta {
            entries: items.iter().filter_map(normalize).collect(),
            card_states,
        })
    }
}

fn character_room(sync: &Value) -> Option<String> {
    let rooms = sync.get("rooms")?.as_array()?;
    let room = rooms
        .iter()
        .find(|room| room.get("kind").and_then(Value::as_str) == Some("character"))
        .or(rooms.first())?;
    let id = room.get("room_id").or_else(|| room.get("id"))?;
    let id = id
        .as_str()
        .map(str::to_owned)
        .or_else(|| id.as_i64().map(|n| n.to_string()))?;
    id.chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        .then_some(id)
}

fn integer(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text_of<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn normalize(item: &Value) -> Option<Entry> {
    static NUMBERING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\d+[.)]\s*").expect("numbering rule"));
    let entry = match text_of(item, "role") {
        "agent_request" => {
            let request = item.get("request")?;
            // The key reaches the ledger and the terminal, so only a short identifier.
            let key = integer(item.get("seq"))
                .map(|seq| seq.to_string())
                .or_else(|| {
                    let id = item.get("id")?.as_str()?;
                    (id.len() <= 64
                        && id
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'))
                    .then(|| id.to_owned())
                })?;
            let kind = match text_of(request, "kind") {
                "choice" => ApprovalKind::Choice,
                "otp" => ApprovalKind::Otp,
                _ => ApprovalKind::Card,
            };
            let options = request
                .get("options")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|option| untrusted(&NUMBERING.replace(text_of(option, "label"), "")))
                .filter(|label| !label.is_empty())
                .collect();
            Entry::Card(Card {
                key,
                kind,
                question: untrusted(text_of(request, "question")),
                options,
                open: matches!(text_of(item, "state"), "" | "pending"),
            })
        }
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
        let keyed = |id: &str| match normalize(
            &json!({"id": id, "role": "agent_request", "request": {}}),
        ) {
            Some(Entry::Card(card)) => Some(card.key),
            _ => None,
        };
        assert_eq!(keyed("card-1_a").as_deref(), Some("card-1_a"));
        for forged in ["a\tb", "x\n1\tpickle", "승인", &"a".repeat(65)] {
            assert_eq!(keyed(forged), None, "{forged:?}");
        }
        assert_eq!(
            normalize(&json!({"role": "subagent", "path": "a/b/검색"})),
            Some(Entry::Progress("작업 위임: 검색".into()))
        );
        assert_eq!(
            normalize(&json!({"role": "assistant", "text": "<bubble>답</bubble>"})),
            Some(Entry::Reply("답".into()))
        );
        assert_eq!(normalize(&json!({"role": "assistant", "text": ""})), None);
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
