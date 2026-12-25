use std::collections::BTreeSet;

use crate::model::Transport;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const KEPT: usize = 32;
const TEXT_BYTES: usize = 512;
const DISPLAY_BYTES: usize = 512;

#[derive(Clone, Serialize, Deserialize)]
struct Reason {
    digest: String,
    text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reasons {
    v: u8,
    reasons: Vec<Reason>,
    hidden: BTreeSet<String>,
}

impl Reasons {
    pub fn empty() -> Self {
        Self {
            v: 2,
            reasons: Vec::new(),
            hidden: BTreeSet::new(),
        }
    }

    fn single(raw: &str) -> Self {
        let mut list = Self::empty();
        list.insert(raw);
        list
    }

    pub fn is_valid(&self) -> bool {
        self.v == 2 && !self.reasons.is_empty()
    }

    pub fn decode(raw: &str) -> Self {
        match serde_json::from_str::<Self>(raw) {
            Ok(list) if list.is_valid() => list,
            // The previous format was plain text. Separators in it are not metadata.
            _ => Self::single(raw),
        }
    }

    fn contains(&self, digest: &str) -> bool {
        self.reasons.iter().any(|item| item.digest == digest) || self.hidden.contains(digest)
    }

    pub fn insert(&mut self, raw: &str) -> bool {
        let digest = format!("{:x}", Sha256::digest(raw.as_bytes()));
        if self.contains(&digest) {
            return false;
        }
        if self.reasons.len() < KEPT {
            self.reasons.push(Reason {
                digest,
                text: bounded(raw, TEXT_BYTES),
            });
        } else {
            self.hidden.insert(digest);
        }
        true
    }

    pub fn extend(&mut self, other: &Self) -> bool {
        let before = self.len();
        for item in &other.reasons {
            if self.contains(&item.digest) {
                continue;
            }
            if self.reasons.len() < KEPT {
                self.reasons.push(item.clone());
            } else {
                self.hidden.insert(item.digest.clone());
            }
        }
        for digest in &other.hidden {
            if !self.contains(digest) {
                self.hidden.insert(digest.clone());
            }
        }
        self.len() != before
    }

    fn len(&self) -> usize {
        self.reasons.len() + self.hidden.len()
    }

    pub fn confirmation(&self, transport: Transport, omitted: usize) -> String {
        let mut digests: Vec<_> = self
            .reasons
            .iter()
            .map(|r| &r.digest)
            .chain(&self.hidden)
            .collect();
        digests.sort_unstable();
        // Include even the digests whose text no longer fits in storage.
        let mut identity = format!("{transport}:{omitted}");
        for digest in digests {
            identity.push(':');
            identity.push_str(digest);
        }
        format!("{:x}", Sha256::digest(identity.as_bytes()))
    }

    pub fn render(&self) -> (String, usize) {
        let mut visible: Vec<_> = self.reasons.iter().map(|r| display_text(&r.text)).collect();
        loop {
            let omitted = self.len() - visible.len();
            let marker = if omitted == 0 {
                String::new()
            } else {
                format!("; (+{omitted} more)")
            };
            let text = visible.join("; ");
            let limit = DISPLAY_BYTES - marker.len();
            if text.len() <= limit || visible.len() <= 1 {
                return (bounded(&text, limit) + &marker, omitted);
            }
            visible.pop();
        }
    }
}

pub(crate) fn display_text(raw: &str) -> String {
    let escaped = bounded(raw, DISPLAY_BYTES)
        .replace(char::is_control, " ")
        .replace("; ", "； ");
    bounded(&escaped, DISPLAY_BYTES)
}

fn bounded(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}
