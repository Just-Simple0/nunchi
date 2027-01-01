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
    match value {
        Value::String(text) => matched(text),
        Value::Array(items) => items.iter().find_map(signal),
        Value::Object(fields) => fields
            .iter()
            .find_map(|(key, value)| field_signal(key, value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

fn field_signal(key: &str, value: &Value) -> Option<&'static str> {
    let active = match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    };
    if !active {
        return None;
    }
    matched(key).or_else(|| signal(value))
}

pub fn upgrade(status: u16, bytes: &[u8]) -> Option<MuseError> {
    let word = match serde_json::from_slice(bytes) {
        Ok(value) => signal(&value),
        Err(_) => matched(&String::from_utf8_lossy(bytes)),
    };
    if let Some(word) = word {
        return Some(MuseError::new("blocked", word));
    }
    matches!(status, 403 | 423 | 429 | 451)
        .then(|| MuseError::new("forbidden", &format!("HTTP {status}")))
}

pub fn auth_response(status: u16, bytes: &[u8]) -> Result<Value, MuseError> {
    let value = classify_response(status, bytes, true)?;
    // Authentication has no chat content. A challenge can appear anywhere,
    // even on a 200 without the expected token or VM fields.
    if let Some(word) = signal(&value) {
        return Err(MuseError::new("blocked", word));
    }
    Ok(value)
}

pub fn response(status: u16, bytes: &[u8]) -> Result<Value, MuseError> {
    classify_response(status, bytes, false)
}

fn classify_response(status: u16, bytes: &[u8], auth: bool) -> Result<Value, MuseError> {
    let json = serde_json::from_slice::<Value>(bytes).ok();
    let success = (200..300).contains(&status);
    if auth && success && json.is_none() {
        let reason = matched(&String::from_utf8_lossy(bytes)).unwrap_or("non-JSON auth response");
        return Err(MuseError::new("forbidden", reason));
    }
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
        .find_map(|(key, field)| field_signal(key, field))
        {
            return Err(MuseError::new("blocked", word));
        }
        if !v.is_object() {
            // The envelope check above saw nothing, so scan the whole value.
            return Err(match signal(&v) {
                Some(word) => MuseError::new("blocked", word),
                None => MuseError::new("protocol", "unexpected response shape"),
            });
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
            Some(reason) => Self::Blocked {
                reason: reason.into(),
            },
            None => Self::Failed(error.to_string().into()),
        }
    }
}
