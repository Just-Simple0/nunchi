//! Classify refusals before any retry. Only constant codes or matched words escape.
use nunchi_core::provider::ProviderError;
use serde_json::Value;

use super::MuseError;

const SIGNALS: &[&str] = &[
    "suspend",
    "banned",
    "block",
    "restrict",
    "captcha",
    "warning",
    "locked",
    "disabled",
    "terminated",
    "strike",
    "violation",
    "정지",
    "제한",
    "차단",
    "경고",
    "checkpoint",
];

fn matched(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    SIGNALS.iter().copied().find(|word| lower.contains(word))
}

pub fn signal(value: &Value) -> Option<&'static str> {
    matched(&value.to_string())
}

pub fn upgrade(status: u16, bytes: &[u8]) -> Option<MuseError> {
    let word = serde_json::from_slice(bytes)
        .ok()
        .as_ref()
        .and_then(signal)
        .or_else(|| matched(&String::from_utf8_lossy(bytes)));
    if let Some(word) = word {
        return Some(MuseError::new("blocked", word));
    }
    matches!(status, 403 | 423 | 429 | 451)
        .then(|| MuseError::new("forbidden", &format!("HTTP {status}")))
}

pub fn auth_response(status: u16, bytes: &[u8]) -> Result<Value, MuseError> {
    let value = response(status, bytes)?;
    // Authentication has no chat content. A challenge can appear anywhere,
    // even on a 200 without the expected token or VM fields.
    if let Some(word) = signal(&value) {
        return Err(MuseError::new("blocked", word));
    }
    Ok(value)
}

pub fn response(status: u16, bytes: &[u8]) -> Result<Value, MuseError> {
    let json = serde_json::from_slice::<Value>(bytes).ok();
    let success = (200..300).contains(&status);
    if success
        && json
            .as_ref()
            .is_some_and(|v| v["ok"] != false && v["error"].is_null())
        && let Some(v) = json
    {
        // Only inspect envelope fields, never ordinary chat replies.
        if let Some(word) = [
            "type",
            "reason",
            "status",
            "challenge",
            "checkpoint",
            "captcha",
        ]
        .iter()
        .filter_map(|key| v.get(*key).map(|field| (*key, field)))
        .filter(|(_, field)| !field.is_null() && **field != false)
        .find_map(|(key, field)| matched(key).or_else(|| signal(field)))
        {
            return Err(MuseError::new("blocked", word));
        }
        return Ok(v);
    }
    if let Some(block) = upgrade(status, bytes) {
        return Err(block);
    }
    let error = match status {
        401 if json.is_some_and(|v| {
            v["type"] == "hatchAdmissionInvalidated" && v["reason"] == "session"
        }) =>
        {
            MuseError::login()
        }
        401 | 300..=399 => MuseError::new("forbidden", &format!("HTTP {status}")),
        502..=504 => MuseError::new("vm_unavailable", "VM unavailable"),
        _ if success => MuseError::new("protocol", "invalid or unsuccessful response"),
        _ => MuseError::new("http", &format!("HTTP {status}")),
    };
    Err(error)
}

impl MuseError {
    pub fn block_reason(&self) -> Option<String> {
        match self.kind {
            "blocked" | "forbidden" => Some(self.to_string()),
            "tls_cert" | "pin_mismatch" => Some(self.kind.into()),
            _ => None,
        }
    }
}

impl From<MuseError> for ProviderError {
    fn from(error: MuseError) -> Self {
        match error.block_reason() {
            Some(reason) => Self::Blocked { reason },
            None => Self::Failed(error.to_string()),
        }
    }
}
