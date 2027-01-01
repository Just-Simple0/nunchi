//! One task's round trip: send the prompt, poll the room, decide when Pickle is done.
//!
//! Completion rule (`still_working`) and the card TTL are ported from oheasy
//! `rust/src/core.rs` (`still_working`, `wait`, `expire_cards`) at commit 90356628
//! (MIT License, Copyright (c) 2026 fivetaku); see THIRD_PARTY_NOTICES.md.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use nunchi_core::model::ApprovalOutcome;
use nunchi_core::provider::{ProviderError, ProviderEvent};
use regex::Regex;
use tokio::time::Instant;

use super::Latch;
use super::cards::outcome;
use super::room::{Delta, Entry, Room};
use super::session::Session;
use super::settings::Settings;
use super::text::clean;
use crate::task_events::TaskEvents;

pub(crate) async fn run(
    session: &Session,
    latch: &Latch,
    settings: &Settings,
    prompt: &str,
    sink: &mut TaskEvents<'_>,
) -> Result<(), ProviderError> {
    let room = Room::open(session, sink.hub.state(), latch).await?;
    // Pickle pairs replies with prompts only by order, so what arrived since the last task
    // may be its late answer or a conversation the person had in the app. Only the count
    // is recorded. A suspension notice stops the task after its delta is handled.
    let backlog = room.fetch().await?;
    let block = backlog.block();
    let messages = backlog
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Progress(_) | Entry::Reply(_)))
        .count();
    if let Some(event) = unstored(messages, false) {
        sink.emit(event)?;
    }
    // Earlier tasks' approvals were closed when those tasks ended, so these stay history
    // unless this task re-recorded the card itself.
    for (key, outcome) in backlog.closed {
        sink.emit(ProviderEvent::ApprovalResolved { key, outcome })?;
    }
    // A new prompt would be read as the answer to a card still open in the app, whether
    // it showed up now or in an earlier task, so it is not sent.
    let held = match room.open_card().await? {
        Some(request) => {
            sink.emit(ProviderEvent::Approval(request))?;
            true
        }
        None => false,
    };
    if let Some(block) = block {
        return Err(block);
    }
    if held {
        return Err(ProviderError::Failed(
            "not sent: an approval card from an earlier exchange is still open in the Pickle \
             app; answer it there first"
                .into(),
        ));
    }
    room.post(prompt).await?;
    sink.emit(ProviderEvent::Delivered)?;
    let mut watch = Watch::new(clean(prompt), Instant::now(), settings);
    loop {
        tokio::time::sleep(settings.poll_interval).await;
        let fetched = room.fetch().await;
        let now = Instant::now();
        let block = match fetched {
            Ok(delta) => {
                let block = delta.block();
                for event in watch.absorb(delta, now) {
                    sink.emit(event)?;
                }
                block
            }
            Err(blocked @ ProviderError::Blocked { .. }) => Some(blocked),
            Err(error) => return Err(error),
        };
        // A blocked task never reaches its verdict, so its answers are kept as progress.
        if let Some(block) = block {
            if let Some(event) = watch.replies_so_far() {
                sink.emit(event)?;
            }
            return Err(block);
        }
        if let Some(events) = watch.verdict(now) {
            for event in events {
                sink.emit(event)?;
            }
            return Ok(());
        }
    }
}

/// Reports assistant messages that began before the prompt was sent, without their content.
/// One task may report several times, each for messages not reported before. `missed` means
/// the fetch may have skipped some, so the count is only a lower bound.
pub(crate) fn unstored(count: usize, missed: bool) -> Option<ProviderEvent> {
    let at_least = if missed { "적어도 " } else { "" };
    (count > 0).then(|| {
        ProviderEvent::Note(format!(
            "[저장하지 않은 메시지] 이 작업을 보내기 전에 시작된 비서 메시지 {at_least}{count}건을 새로 확인했어. \
             이전 작업의 늦은 답인지 앱에서 나눈 대화인지 구분할 수 없어서 내용은 저장하지 않았어. \
             비서 앱에서 볼 수 있어."
        ))
    })
}

pub(crate) enum Seen {
    Progress,
    Reply(String),
    Card,
}

pub(crate) struct Watch<'s> {
    settings: &'s Settings,
    echo: Option<String>,
    seen: Vec<Seen>,
    open_cards: BTreeMap<String, Instant>,
    last_change: Instant,
    deadline: Instant,
}

impl<'s> Watch<'s> {
    pub(crate) fn new(prompt: String, now: Instant, settings: &'s Settings) -> Self {
        Self {
            settings,
            echo: Some(prompt),
            seen: Vec::new(),
            open_cards: BTreeMap::new(),
            last_change: now,
            deadline: now + settings.max_wait,
        }
    }

    pub(crate) fn absorb(&mut self, delta: Delta, now: Instant) -> Vec<ProviderEvent> {
        let mut events = Vec::new();
        for entry in delta.entries {
            match entry {
                Entry::Sent(text) => {
                    if self.echo.as_ref() == Some(&text) {
                        self.echo = None;
                    }
                    continue;
                }
                Entry::Progress(text) => {
                    events.push(ProviderEvent::Progress(text.into()));
                    self.seen.push(Seen::Progress);
                }
                Entry::Reply(text) => self.seen.push(Seen::Reply(text)),
                Entry::Card(card) => {
                    if card.open && !self.open_cards.contains_key(&card.key) {
                        self.open_cards.insert(card.key.clone(), now);
                        events.push(ProviderEvent::Approval(card.request()));
                    }
                    self.seen.push(Seen::Card);
                }
            }
            self.last_change = now;
        }
        for (key, state) in delta.card_states {
            let Some(outcome) = outcome(&state) else {
                continue;
            };
            if self.open_cards.remove(&key).is_some() {
                events.push(ProviderEvent::ApprovalResolved { key, outcome });
                self.last_change = now;
                // Time spent waiting on the person does not count against the budget.
                self.deadline = self.deadline.max(now + self.settings.max_wait);
            }
        }
        events
    }

    /// The final events once the task is over, else `None`.
    pub(crate) fn verdict(&self, now: Instant) -> Option<Vec<ProviderEvent>> {
        if let Some((key, _)) = self
            .open_cards
            .iter()
            .find(|(_, opened)| now.duration_since(**opened) >= self.settings.card_ttl)
        {
            return Some(vec![
                ProviderEvent::ApprovalResolved {
                    key: key.clone(),
                    outcome: ApprovalOutcome::Expired,
                },
                ProviderEvent::Failed(
                    format!(
                        "an approval was not answered within {:?}",
                        self.settings.card_ttl
                    )
                    .into(),
                ),
            ]);
        }
        if !self.open_cards.is_empty() {
            return None;
        }
        let replies = self.replies();
        let quiet = now.duration_since(self.last_change) >= self.settings.quiet;
        if !replies.is_empty() && quiet && !still_working(&self.seen) {
            return Some(vec![ProviderEvent::Reply(replies.join("\n\n").into())]);
        }
        (now >= self.deadline).then(|| vec![ProviderEvent::Failed("timeout".into())])
    }

    /// The answers collected so far, for a task stopped before its verdict.
    pub(crate) fn replies_so_far(&self) -> Option<ProviderEvent> {
        let replies = self.replies();
        (!replies.is_empty()).then(|| {
            ProviderEvent::Progress(format!("[정지 전 받은 답] {}", replies.join("\n\n")).into())
        })
    }

    fn replies(&self) -> Vec<&str> {
        self.seen
            .iter()
            .filter_map(|seen| match seen {
                Seen::Reply(text) => Some(text.as_str()),
                Seen::Progress | Seen::Card => None,
            })
            .collect()
    }
}

/// Pickle is still busy when nothing came back, when a delegated job has no reply after
/// it, or when every reply only announces a result ("정리해서 보내 드릴게요").
pub(crate) fn still_working(seen: &[Seen]) -> bool {
    static ANNOUNCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(할게|줄게|올게|볼게|드릴게|할게요|줄게요|올게요|볼게요|드릴게요|하겠습니다|드리겠습니다)\s*[!.~]*\s*$")
            .expect("announce rule")
    });
    if seen.is_empty() {
        return true;
    }
    if let Some(last) = seen.iter().rposition(|s| matches!(s, Seen::Progress))
        && !seen[last + 1..]
            .iter()
            .any(|s| matches!(s, Seen::Reply(_) | Seen::Card))
    {
        return true;
    }
    let mut replies = seen
        .iter()
        .filter_map(|s| match s {
            Seen::Reply(text) => Some(text),
            Seen::Progress | Seen::Card => None,
        })
        .peekable();
    replies.peek().is_some()
        && replies.all(|text| text.chars().count() < 120 && ANNOUNCE.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Seen {
        Seen::Reply(text.into())
    }

    #[test]
    fn announcements_and_unanswered_delegations_mean_still_working() {
        assert!(still_working(&[]));
        assert!(still_working(&[Seen::Progress]));
        assert!(still_working(&[reply("정리해서 알려 드릴게요!")]));
        assert!(!still_working(&[reply(
            "식당 6곳을 찾았어요. 1) 고깃집 ..."
        )]));
        assert!(!still_working(&[Seen::Progress, reply("결과입니다")]));
        assert!(still_working(&[reply("결과입니다"), Seen::Progress]));
    }
}
