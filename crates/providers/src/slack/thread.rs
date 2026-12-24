//! Decides which of the assistant's thread messages are progress and which are the answer.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use tokio::time::Instant;

use super::text::before_marker;

/// The plain text of the assistant's messages by timestamp. Slack timestamps have a fixed
/// width, so their text order is the posting order.
pub(super) type Snapshot = BTreeMap<String, String>;

/// A message this long right before the answer is an earlier part of it. Assistants split at
/// paragraphs, far below any message limit: a real answer came as 1,888, 2,017 and 1,231
/// characters after a 25-character note. The limit is low because a note joined to the answer does
/// no harm, while a missing part does.
const PART_CHARS: usize = 500;

pub(super) struct Thread {
    marker: String,
    quiet: Duration,
    messages: Snapshot,
    /// When `messages` last changed.
    changed: Instant,
    recorded: HashMap<String, String>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Update {
    pub progress: Vec<String>,
    pub reply: Option<String>,
}

struct Message {
    ts: String,
    body: String,
    marked: bool,
    part: bool,
    settled: bool,
}

impl Thread {
    pub fn new(marker: String, quiet: Duration) -> Self {
        Self {
            marker,
            quiet,
            messages: Snapshot::new(),
            changed: Instant::now(),
            recorded: HashMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Takes the whole thread as it is now. A message counts as progress once two reads in a row
    /// saw the same text, so an answer streamed by editing is not recorded piece by piece.
    pub fn update(&mut self, now: Instant, snapshot: Snapshot) -> Update {
        if snapshot != self.messages {
            self.changed = now;
        }
        let previous = std::mem::replace(&mut self.messages, snapshot);
        let messages = self.parse(&previous);
        let quiet = now.duration_since(self.changed) >= self.quiet;
        let last = messages
            .iter()
            .rposition(|message| message.marked)
            .or_else(|| messages.len().checked_sub(1).filter(|_| quiet));
        let Some(last) = last else {
            let settled = messages.into_iter().filter(|message| message.settled);
            return Update {
                progress: self.record(settled),
                reply: None,
            };
        };
        // The marker can also come alone, after the answer.
        let mut start = last;
        while start > 0 && (messages[start].body.is_empty() || messages[start - 1].part) {
            start -= 1;
        }
        let (answer, others): (Vec<_>, Vec<_>) = messages
            .into_iter()
            .enumerate()
            .partition(|(index, _)| (start..=last).contains(index));
        let parts: Vec<String> = answer
            .into_iter()
            .map(|(_, message)| message.body)
            .collect();
        Update {
            progress: self.record(others.into_iter().map(|(_, message)| message)),
            reply: Some(parts.join("\n").trim().to_owned()),
        }
    }

    /// Everything seen but not recorded yet, for when there is no time left to wait.
    pub fn flush(&mut self) -> Vec<String> {
        let messages = self.parse(&Snapshot::new());
        self.record(messages.into_iter())
    }

    fn parse(&self, previous: &Snapshot) -> Vec<Message> {
        self.messages
            .iter()
            .map(|(ts, text)| {
                let answer = before_marker(text, &self.marker);
                Message {
                    ts: ts.clone(),
                    marked: answer.is_some(),
                    body: answer.unwrap_or_else(|| text.trim().to_owned()),
                    part: text.chars().count() >= PART_CHARS,
                    settled: previous.get(ts) == Some(text),
                }
            })
            .collect()
    }

    /// The texts that are new, or changed since they were recorded.
    fn record(&mut self, messages: impl Iterator<Item = Message>) -> Vec<String> {
        messages
            .filter(|message| !message.body.is_empty())
            .filter_map(|message| {
                let known = self.recorded.insert(message.ts, message.body.clone());
                (known.as_ref() != Some(&message.body)).then_some(message.body)
            })
            .collect()
    }
}
