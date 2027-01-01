//! Ported from oheasy `rust/src/muse_cli.rs` (approval_card) at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.
//! Read only. Decisions belong to the person in the Muse app.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nunchi_core::model::{ApprovalKind, ApprovalOutcome};
use nunchi_core::provider::{ApprovalRequest, ProviderError, ProviderEvent};
use serde_json::Value;
use tokio::time::Instant;

use super::{budget::TaskEvents, routes::APPROVALS, rpc::Rpc};
use crate::pickle::card_key;

pub struct Approvals {
    open: BTreeMap<String, Instant>,
}

#[derive(Default)]
struct Snapshot {
    pending: BTreeMap<String, ApprovalRequest>,
    closed: BTreeMap<String, ApprovalOutcome>,
}

async fn fetch(rpc: &mut Rpc<'_>) -> Result<Snapshot, ProviderError> {
    let value = rpc.call(APPROVALS, "", &[]).await?;
    let body = value.get("result").unwrap_or(&value);
    let items = body
        .get("pending_approvals")
        .or_else(|| body.get("pending"))
        .and_then(Value::as_array)
        .ok_or_else(|| ProviderError::Failed("unreadable Muse approvals".into()))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProviderError::Failed("invalid clock".into()))?;
    let mut snapshot = Snapshot::default();
    for item in items {
        let id = match &item["approval_id"] {
            Value::String(s) => s.clone(),
            Value::Null => return Err(ProviderError::Failed("missing approval id".into())),
            other => other.to_string(),
        };
        let key = card_key(id);
        let expired = item["request_expires_at_ms"]
            .as_f64()
            .is_some_and(|ms| ms > 0.0 && ms <= now.as_secs_f64() * 1000.0);
        let outcome = match item["status"].as_str() {
            Some("expired") => ApprovalOutcome::Expired,
            Some("pending") if expired => ApprovalOutcome::Expired,
            Some("pending") => {
                snapshot
                    .pending
                    .insert(key.clone(), request(rpc, item, key)?);
                continue;
            }
            Some("superseded" | "cancelled" | "canceled") => ApprovalOutcome::Superseded,
            Some(_) => ApprovalOutcome::Answered,
            None => return Err(ProviderError::Failed("missing approval status".into())),
        };
        snapshot.closed.insert(key, outcome);
    }
    Ok(snapshot)
}

fn request(rpc: &Rpc<'_>, item: &Value, key: String) -> Result<ApprovalRequest, ProviderError> {
    const MAX_OPTIONS: usize = 16;
    let display = &item["display"];
    let pick = |keys: &[&str]| keys.iter().find_map(|k| display[*k].as_str());
    let question = [
        display["permission_question"]["text"].as_str(),
        pick(&["action_description", "action_label", "display_name"]),
        pick(&["short_explanation", "purpose_summary", "scope_summary"]),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let options: Vec<_> = item["decision_options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            o["label_text"]
                .as_str()
                .or_else(|| o.as_str())
                .or_else(|| o["kind"].as_str())
        })
        .map(|label| rpc.text(label))
        .filter(|label| !label.is_empty())
        .take(MAX_OPTIONS + 1)
        .map(Into::into)
        .collect();
    if options.len() > MAX_OPTIONS {
        return Err(ProviderError::Failed(
            format!("Muse approval exceeds {MAX_OPTIONS} options").into(),
        ));
    }
    Ok(ApprovalRequest {
        key,
        kind: ApprovalKind::Card,
        question: rpc.text(&question.replace("{assistant}", "뮤즈")).into(),
        options,
    })
}

impl Approvals {
    pub async fn baseline(
        rpc: &mut Rpc<'_>,
        sink: &mut TaskEvents<'_>,
    ) -> Result<Self, ProviderError> {
        let pending = fetch(rpc).await?.pending;
        if !pending.is_empty() {
            sink.emit(ProviderEvent::Note(format!(
                "열린 승인 {}건: 앱에서 확인",
                pending.len()
            )))?;
            for request in pending.into_values() {
                sink.emit(ProviderEvent::Approval(request))?;
            }
            return Err(ProviderError::Failed(
                "pending approval: answer it in the Muse app".into(),
            ));
        }
        Ok(Self {
            open: BTreeMap::new(),
        })
    }

    pub async fn poll(
        &mut self,
        rpc: &mut Rpc<'_>,
        sink: &mut TaskEvents<'_>,
        ttl: Duration,
    ) -> Result<bool, ProviderError> {
        let snapshot = fetch(rpc).await?;
        let mut changed = false;
        let resolved: Vec<_> = self
            .open
            .keys()
            .filter(|key| !snapshot.pending.contains_key(*key))
            .cloned()
            .collect();
        for key in resolved {
            self.open.remove(&key);
            let outcome = snapshot
                .closed
                .get(&key)
                .copied()
                .unwrap_or(ApprovalOutcome::Answered);
            sink.emit(ProviderEvent::ApprovalResolved { key, outcome })?;
            changed = true;
        }
        for (key, request) in snapshot.pending {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.open.entry(key) {
                slot.insert(Instant::now() + ttl);
                sink.emit(ProviderEvent::Approval(request))?;
                changed = true;
            }
        }
        Ok(changed)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.open.values().copied().min()
    }

    pub fn timeout(&self, sink: &mut TaskEvents<'_>) -> Result<(), ProviderError> {
        for (key, expires) in &self.open {
            if *expires <= Instant::now() {
                sink.emit(ProviderEvent::ApprovalResolved {
                    key: key.clone(),
                    outcome: ApprovalOutcome::Expired,
                })?;
            }
        }
        let reason = if self.open.is_empty() {
            "timeout"
        } else {
            "approval expired"
        };
        sink.emit(ProviderEvent::Failed(reason.into()))
    }
}
