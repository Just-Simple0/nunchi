use super::{EventKind, Result, write_event};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::io;

const MAX_EVENTS: i64 = 2048;
const MAX_BYTES: i64 = 8 * 1024 * 1024;
const NOTICE: &str = "[생략한 진행 기록] 작업별 저장 한도를 넘어 진행 보고 일부를 생략했어. 최종 답은 그대로 기록해.";

// state::put reserves this owner. Keep one row per task with notes as long as
// its events exist: even a finished task can receive a late report.
pub(super) const OWNER: &str = "nunchi:progress-notes";

#[derive(Default, Deserialize, Serialize)]
struct Notes {
    count: u32,
    bytes: i64,
    omitted: bool,
}

impl Notes {
    fn load(tx: &Connection, id: &str) -> Result<Self> {
        let mut query =
            tx.prepare_cached("SELECT value FROM provider_state WHERE agent=?1 AND key=?2")?;
        let raw = query
            .query_row(params![OWNER, id], |r| r.get::<_, String>(0))
            .optional()?;
        match raw {
            Some(raw) => Ok(serde_json::from_str(&raw).map_err(io::Error::other)?),
            None => Ok(Self::default()),
        }
    }
}

/// Called under the same write transaction as the append. events_by_task narrows
/// the scan; octet_length counts even bytes after NUL without fetching the text.
pub(super) fn fits(tx: &Connection, id: &str, text: &str) -> Result<bool> {
    let notes = Notes::load(tx, id)?;
    let bytes = i64::try_from(text.len()).map_err(io::Error::other)?;
    // Schema 8 represents notes as progress. Offset both limits by exactly the
    // notes written by this ledger, never by matching assistant-controlled text.
    let rows = MAX_EVENTS + i64::from(notes.count);
    let mut query = tx.prepare_cached(
        "SELECT count(*) < ?2 AND coalesce(sum(bytes), 0) - ?5 + ?3 <= ?4
         FROM (SELECT octet_length(text) AS bytes FROM events
               WHERE task_id=?1 AND kind='progress' LIMIT ?2)",
    )?;
    let args = params![id, rows, bytes, MAX_BYTES, notes.bytes];
    Ok(query.query_row(args, |row| row.get(0))?)
}

pub(super) enum Note<'a> {
    Adapter(&'a str),
    Omission,
}

pub(super) fn note(tx: &Connection, id: &str, note: Note<'_>, now: i64) -> Result<()> {
    let mut notes = Notes::load(tx, id)?;
    let text = match note {
        Note::Adapter(text) => text,
        Note::Omission if notes.omitted => return Ok(()),
        Note::Omission => {
            notes.omitted = true;
            NOTICE
        }
    };
    // The one omission notice must fit even when the assistant used the last slot.
    write_event(tx, id, EventKind::Progress, text, now)?;
    notes.count = notes
        .count
        .checked_add(1)
        .ok_or_else(|| io::Error::other("too many notes"))?;
    notes.bytes = notes
        .bytes
        .checked_add(i64::try_from(text.len()).map_err(io::Error::other)?)
        .ok_or_else(|| io::Error::other("too many note bytes"))?;
    let value = serde_json::to_string(&notes).map_err(io::Error::other)?;
    tx.execute(
        "INSERT INTO provider_state (agent,key,value,updated_ms) VALUES (?1,?2,?3,?4)
         ON CONFLICT(agent,key) DO UPDATE SET value=excluded.value, updated_ms=excluded.updated_ms",
        params![OWNER, id, value, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Ledger;
    use crate::model::{ApprovalKind, ApprovalOutcome, ApprovalState, HistoryQuery, TaskState};
    use crate::provider::{ApprovalRequest, ProviderEvent};

    #[test]
    fn adapter_keys_cannot_replace_note_accounting() {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let id = ledger.create_task("a", "start").unwrap().id;
        assert!(ledger.set_provider_state(OWNER, &id, "x").is_err());
        ledger.set_provider_state("a", &id, "cursor").unwrap();
        ledger
            .record(&id, &ProviderEvent::Note("status".into()))
            .unwrap();
        assert_eq!(
            ledger.provider_state("a", &id).unwrap().as_deref(),
            Some("cursor")
        );
    }

    #[test]
    fn matching_assistant_text_cannot_suppress_the_real_notice() {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let id = ledger.create_task("a", "start").unwrap().id;
        let report = |text| ledger.record(&id, &ProviderEvent::Progress(text)).unwrap();
        report(NOTICE.into());
        report("x".repeat(8 * 1024 * 1024).into());
        report("y".repeat(8 * 1024 * 1024).into());
        let events = ledger
            .history(&HistoryQuery {
                limit: 4,
                ..Default::default()
            })
            .unwrap();
        let notice = Some(NOTICE.into());
        assert_eq!(events.iter().filter(|e| e.text == notice).count(), 2);
    }

    #[test]
    fn notice_does_not_consume_the_remaining_progress_bytes() {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let id = ledger.create_task("a", "start").unwrap().id;
        let report = |text| ledger.record(&id, &ProviderEvent::Progress(text)).unwrap();
        report("\0".repeat(8 * 1024 * 1024 - 1).into());
        report("xx".into());
        report("z".into());
        let last = ledger
            .history(&HistoryQuery {
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(last[0].text, Some("z".into()));
    }

    #[test]
    fn history_stays_readable_by_0_3_1_with_one_notice_even_after_restart() {
        // Fixed schema-8 vocabulary from 0.3.1. New kinds need a schema version.
        const KNOWN: &[&str] = &[
            "submitted",
            "lease_expired",
            "delivered",
            "progress",
            "reply",
            "failed",
            "approval",
            "approval_resolved",
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        let ledger = Ledger::open(&path).unwrap();
        let id = ledger.create_task("a", "start").unwrap().id;
        let oversized = ProviderEvent::Progress("x".repeat(8 * 1024 * 1024 + 1).into());
        ledger.record(&id, &oversized).unwrap();
        ledger
            .record(&id, &ProviderEvent::Reply("done".into()))
            .unwrap();
        drop(ledger);
        let reopened = Ledger::open(&path).unwrap();
        reopened.record(&id, &oversized).unwrap();
        let conn = reopened.lock();
        let mut query = conn
            .prepare("SELECT kind, text FROM events ORDER BY seq")
            .unwrap();
        let mut rows = query.query([]).unwrap();
        let mut notices = 0;
        while let Some(row) = rows.next().unwrap() {
            let kind: String = row.get(0).unwrap();
            assert!(KNOWN.contains(&kind.as_str()), "unknown kind: {kind}");
            if kind == "progress" {
                let text: String = row.get(1).unwrap();
                assert_eq!(text, NOTICE);
                notices += 1;
            }
        }
        assert_eq!(notices, 1);
    }

    #[test]
    fn byte_limit_counts_utf8_after_nul_and_preserves_approvals_and_failure() {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let id = ledger.create_task("a", "start").unwrap().id;
        let record = |event| ledger.record(&id, &event).unwrap();
        record(ProviderEvent::Progress(
            "\0".repeat(8 * 1024 * 1024 - 4).into(),
        ));
        record(ProviderEvent::Progress("\0끝".into()));
        record(ProviderEvent::Progress("x".into()));
        record(ProviderEvent::Progress("y".into()));
        let card = record(ProviderEvent::Approval(ApprovalRequest {
            key: "k".into(),
            kind: ApprovalKind::Card,
            question: "OK?".into(),
            options: Vec::new(),
        }));
        assert_eq!(card.state, TaskState::AwaitingApproval);
        let resumed = record(ProviderEvent::ApprovalResolved {
            key: "k".into(),
            outcome: ApprovalOutcome::Answered,
        });
        assert_eq!(resumed.state, TaskState::Working);
        assert_eq!(
            ledger.approvals(false).unwrap()[0].state,
            ApprovalState::Answered
        );
        let failed = record(ProviderEvent::Failed("offline".into()));
        assert_eq!(
            failed.error.as_ref().map(|text| text.raw()),
            Some("offline")
        );
        record(ProviderEvent::Progress("late".into()));
        let tail = ledger
            .history(&HistoryQuery {
                limit: 5,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(tail[0].text, Some("\0끝".into()));
        assert_eq!(tail[1].kind, EventKind::Progress);
        assert_eq!(tail[1].text, Some(NOTICE.into()));
        assert_eq!(tail[2].kind, EventKind::Approval);
        assert_eq!(tail[3].kind, EventKind::ApprovalResolved);
        assert_eq!(tail[4].kind, EventKind::Failed);
    }
}
