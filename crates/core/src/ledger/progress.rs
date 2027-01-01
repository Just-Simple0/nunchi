use super::{EventKind, Result, write_event};
use rusqlite::{Connection, params};

const MAX_EVENTS: i64 = 2048;
const MAX_BYTES: i64 = 8 * 1024 * 1024;
const NOTICE: &str = "[생략한 진행 기록] 작업별 저장 한도를 넘어 진행 보고 일부를 생략했어. 최종 답은 그대로 기록해.";

/// Called under the same write transaction as the append. events_by_task narrows
/// the scan; octet_length counts even bytes after NUL without fetching the text.
pub(super) fn fits(tx: &Connection, id: &str, text: &str) -> Result<bool> {
    let bytes = i64::try_from(text.len()).map_err(std::io::Error::other)?;
    let mut query = tx.prepare_cached(
        "SELECT count(*) < ?2 AND coalesce(sum(bytes), 0) + ?3 <= ?4
         FROM (SELECT octet_length(text) AS bytes FROM events
               WHERE task_id=?1 AND kind='progress' LIMIT ?2)",
    )?;
    Ok(query.query_row(params![id, MAX_EVENTS, bytes, MAX_BYTES], |row| row.get(0))?)
}

pub(super) fn note_once(tx: &Connection, id: &str, now: i64) -> Result<()> {
    // Only check on overflow. Keep the notice readable by older clients as progress:
    // it may add one fixed row beyond the budget so even a full task shows the omission.
    let mut query = tx.prepare_cached(
        "SELECT 1 FROM events WHERE task_id=?1 AND kind='progress' AND text=?2
         ORDER BY seq DESC LIMIT 1",
    )?;
    if !query.exists(params![id, NOTICE])? {
        write_event(tx, id, EventKind::Progress, NOTICE, now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Ledger;
    use crate::model::{ApprovalKind, ApprovalOutcome, ApprovalState, HistoryQuery, TaskState};
    use crate::provider::{ApprovalRequest, ProviderEvent};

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
        let oversized = ProviderEvent::Progress("x".repeat(8 * 1024 * 1024 + 1));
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
        record(ProviderEvent::Progress("\0".repeat(8 * 1024 * 1024 - 4)));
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
        assert_eq!(failed.error.as_deref(), Some("offline"));
        record(ProviderEvent::Progress("late".into()));
        let tail = ledger
            .history(&HistoryQuery {
                limit: 5,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(tail[0].text, "\0끝");
        assert_eq!(tail[1].kind, EventKind::Progress);
        assert_eq!(tail[1].text, NOTICE);
        assert_eq!(tail[2].kind, EventKind::Approval);
        assert_eq!(tail[3].kind, EventKind::ApprovalResolved);
        assert_eq!(tail[4].kind, EventKind::Failed);
    }
}
