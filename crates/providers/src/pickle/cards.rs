//! Pickle approval cards: the card key, what card states mean, and the card map kept in
//! provider state so an open card is remembered across fetches, tasks and daemon restarts.
//!
//! Card parsing and the state mapping are ported from oheasy `rust/src/core.rs`
//! (`normalize`, `expire_cards`) at commit 90356628 (MIT License, Copyright (c) 2026
//! fivetaku); see THIRD_PARTY_NOTICES.md.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use nunchi_core::model::{ApprovalKind, ApprovalOutcome};
use nunchi_core::provider::{ApprovalRequest, ProviderError, StateStore};
use nunchi_core::text::ExternalText;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::room::{integer, text_of};
use super::text::untrusted;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Card {
    pub(crate) key: String,
    pub(crate) kind: ApprovalKind,
    pub(crate) question: ExternalText,
    pub(crate) options: Vec<ExternalText>,
    pub(crate) open: bool,
}

impl Card {
    pub(crate) fn request(self) -> ApprovalRequest {
        ApprovalRequest {
            key: self.key,
            kind: self.kind,
            question: self.question,
            options: self.options,
        }
    }
}

const CARDS: &str = "cards";
const PENDING: &str = "pending";

/// A card's latest state and, once its message was seen, what it asks.
#[derive(Serialize, Deserialize)]
struct Known {
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asks: Option<Asks>,
}

#[derive(Serialize, Deserialize)]
struct Asks {
    kind: ApprovalKind,
    question: ExternalText,
    options: Vec<ExternalText>,
}

/// The key of a card message or card state: its seq, else its id. The key reaches the
/// ledger and the terminal, so an id that is not a short identifier is replaced by a
/// digest instead of dropping the card.
pub(crate) fn key(item: &Value) -> Option<String> {
    if let Some(seq) = integer(item.get("seq")) {
        return Some(seq.to_string());
    }
    let id = match item.get("id")? {
        Value::String(id) if !id.is_empty() => id.clone(),
        Value::Number(id) => id.to_string(),
        _ => return None,
    };
    Some(card_key(id))
}

pub(crate) fn card_key(id: String) -> String {
    let short = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if short {
        return id;
    }
    let digest = Sha256::digest(id.as_bytes());
    digest[..8].iter().fold("h-".to_owned(), |mut key, byte| {
        write!(key, "{byte:02x}").expect("writing to a String");
        key
    })
}

pub(crate) fn parse(item: &Value) -> Option<Card> {
    static NUMBERING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\d+[.)]\s*").expect("numbering rule"));
    let request = item.get("request")?;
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
        .map(Into::into)
        .collect();
    Some(Card {
        key: key(item)?,
        kind,
        question: untrusted(text_of(request, "question")).into(),
        options,
        open: outcome(text_of(item, "state")).is_none(),
    })
}

pub(crate) fn states(delta: &Value) -> Vec<(String, String)> {
    delta
        .get("card_states")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|card| Some((key(card)?, card.get("state")?.as_str()?.to_owned())))
        .collect()
}

/// `None` while the card still waits for the person.
pub(crate) fn outcome(state: &str) -> Option<ApprovalOutcome> {
    match state {
        "" | PENDING => None,
        "expired" => Some(ApprovalOutcome::Expired),
        "superseded" | "cancelled" | "canceled" => Some(ApprovalOutcome::Superseded),
        _ => Some(ApprovalOutcome::Answered),
    }
}

/// Stores `opened` cards as pending and applies the backend's `states`. Only a backend
/// state closes a stored card. Returns the cards that were pending before this call
/// and are closed now.
pub(crate) async fn remember(
    store: &StateStore,
    opened: Vec<&Card>,
    states: &[(String, String)],
) -> Result<Vec<(String, ApprovalOutcome)>, ProviderError> {
    let mut known = load(store).await?;
    let before: BTreeSet<String> = known
        .iter()
        .filter(|(_, card)| outcome(&card.state).is_none())
        .map(|(key, _)| key.clone())
        .collect();
    let mut changed = false;
    for card in opened.into_iter().filter(|card| card.open) {
        let asks = || Asks {
            kind: card.kind,
            question: card.question.clone(),
            options: card.options.clone(),
        };
        match known.entry(card.key.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(Known {
                    state: PENDING.into(),
                    asks: Some(asks()),
                });
                changed = true;
            }
            // A key first seen in `card_states` holds a placeholder until its message shows up.
            Entry::Occupied(mut slot) if slot.get().asks.is_none() => {
                slot.get_mut().asks = Some(asks());
                changed = true;
            }
            Entry::Occupied(_) => {}
        }
    }
    let mut closed = Vec::new();
    for (key, state) in states {
        // A key first seen here is new to the map, so the map is stored even when the
        // state is still pending; `pending` reads the stored map, not this one.
        let card = match known.entry(key.clone()) {
            Entry::Occupied(card) => card.into_mut(),
            Entry::Vacant(slot) => {
                changed = true;
                slot.insert(Known {
                    state: PENDING.into(),
                    asks: None,
                })
            }
        };
        if card.state == *state {
            continue;
        }
        card.state = state.clone();
        changed = true;
        if let (true, Some(outcome)) = (before.contains(key), outcome(state)) {
            closed.push((key.clone(), outcome));
        }
    }
    if changed {
        let raw = serde_json::to_string(&known).expect("card states serialise");
        store.set(CARDS, &raw).await?;
    }
    Ok(closed)
}

/// A stored card the backend has not closed yet. A card known only from `card_states`
/// gets a placeholder question.
pub(crate) async fn pending(store: &StateStore) -> Result<Option<ApprovalRequest>, ProviderError> {
    let known = load(store).await?;
    Ok(known
        .into_iter()
        .find(|(_, card)| outcome(&card.state).is_none())
        .map(|(key, card)| {
            let asks = card.asks.unwrap_or_else(|| Asks {
                kind: ApprovalKind::Card,
                question: "Pickle 앱에 열린 승인 카드가 있어요".into(),
                options: Vec::new(),
            });
            ApprovalRequest {
                key,
                kind: asks.kind,
                question: asks.question,
                options: asks.options,
            }
        }))
}

/// Fails closed: an unreadable card map could hide an open card.
async fn load(store: &StateStore) -> Result<BTreeMap<String, Known>, ProviderError> {
    match store.get(CARDS).await? {
        None => Ok(BTreeMap::new()),
        Some(raw) => serde_json::from_str(&raw).map_err(|_| {
            ProviderError::Failed(
                "the stored Pickle card states are unreadable, so no prompt is sent".into(),
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn card_states_map_to_outcomes() {
        assert_eq!(outcome("pending"), None);
        assert_eq!(outcome("expired"), Some(ApprovalOutcome::Expired));
        assert_eq!(outcome("superseded"), Some(ApprovalOutcome::Superseded));
        assert_eq!(outcome("answered"), Some(ApprovalOutcome::Answered));
    }

    #[test]
    fn ids_that_are_not_short_identifiers_get_a_digest_key() {
        assert_eq!(key(&json!({"seq": "5", "id": "x"})).as_deref(), Some("5"));
        assert_eq!(key(&json!({"id": "card-1_a"})).as_deref(), Some("card-1_a"));
        assert_eq!(key(&json!({"id": 7})).as_deref(), Some("7"));
        let mut digests = BTreeSet::new();
        for forged in ["a\tb", "x\n1\tpickle", "승인", &"a".repeat(65)] {
            let key = key(&json!({ "id": forged })).unwrap();
            assert!(
                key.len() == 18
                    && key.starts_with("h-")
                    && key[2..].chars().all(|ch| ch.is_ascii_hexdigit()),
                "{forged:?} -> {key:?}"
            );
            assert_eq!(super::key(&json!({ "id": forged })).as_deref(), Some(&*key));
            digests.insert(key);
        }
        assert_eq!(digests.len(), 4);
        assert_eq!(key(&json!({"id": ""})), None);
        let card = parse(&json!({"id": "승인", "request": {"kind": "otp"}})).unwrap();
        assert!(card.open && card.key.starts_with("h-"));
        assert_eq!(
            states(&json!({"card_states": [{"id": "승인", "state": "answered"}]})),
            vec![(card.key, "answered".to_owned())]
        );
    }
}
