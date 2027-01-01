use super::*;
use nunchi_core::{Error, ledger_path};
use rusqlite::Connection;

#[tokio::test]
async fn approval_changes_do_not_consume_progress_slots() {
    let rig = Rig::new("").await;
    let mut cards = 0;
    let mut sent_batch = false;
    let done = rig.run(|path, b| match path {
        "/approvals" => {
            cards += 1;
            if cards == 2 {
                (200, json!({"pending":[{"approval_id":"ask","status":"pending"}]}))
            } else {
                normal(path, b)
            }
        }
        "/chat/history?limit=30" if !sent_batch => {
            sent_batch = true;
            let events = (1..=2046).map(|seq| json!({"seq":seq,"event_name":"message.user",
                "display_text":"progress"})).collect();
            (200, history(Value::Array(events)))
        }
        "/chat/history?limit=30" if cards < 3 => (200, history(json!([]))),
        "/chat/history?limit=30" => (200, history(json!([
            {"seq":2047,"event_name":"message.user","display_text":"overflow"},
            {"seq":2048,"event_name":"message.assistant","status":"done","display_text":"answer"}
        ]))),
        _ => normal(path, b),
    }).await;
    assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("answer"));
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM events WHERE kind IN ('progress','approval','approval_resolved')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2049);
    assert!(
        rig.events()
            .await
            .iter()
            .any(|(_, text)| text.contains("overflow"))
    );
}

#[tokio::test]
async fn approval_counts_only_nonempty_labels_and_rejects_seventeen() {
    for count in [16, 17] {
        let rig = Rig::new("").await;
        let mut options = vec![json!(""), json!(" \t"), json!({"label_text":"\u{200b}"})];
        options.extend((0..count).map(|_| json!({"label_text":"허용"})));
        let done = rig
            .run(|path, _| {
                assert_eq!(path, "/approvals");
                (
                    200,
                    json!({"pending":[{"approval_id":"ask","status":"pending",
                "decision_options":options}]}),
                )
            })
            .await;
        let rows = rig.hub.approvals(false).await.unwrap();
        if count == 16 {
            assert_eq!(rows[0].options, ["허용"; 16]);
        } else {
            assert_eq!(
                done.error.as_ref().map(|text| text.raw()),
                Some("Muse approval exceeds 16 options")
            );
            assert!(rows.is_empty());
        }
    }
}

#[tokio::test]
async fn first_warning_is_recorded_before_the_cursor_and_acknowledged_once() {
    let rig = Rig::new("").await;
    let path = ledger_path(rig.home.path());
    let ledger = Ledger::open(&path).unwrap();
    ledger
        .set_provider_state("muse", "cursor:test-vm", "1")
        .unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER check_order BEFORE INSERT ON provider_state
         WHEN NEW.key LIKE 'cursor:%' AND NEW.value='4'
         AND NOT EXISTS (SELECT 1 FROM routes WHERE enabled=0)
         BEGIN SELECT RAISE(ABORT,'cursor before block'); END;",
    )
    .unwrap();
    let push = json!({"seq":4,"event_name":"message.assistant","message_id":"p",
        "reply_to_message_id":"p","display_text":"warning"});
    let done = rig
        .run(|path, b| match path {
            "/approvals" => normal(path, b),
            "/chat/history?limit=1" => (200, history(json!([push]))),
            "/chat/history?limit=30" => (
                200,
                history(json!([{"seq":2,"event_name":"message.user"}, push])),
            ),
            _ => panic!("unexpected request after warning: {path}"),
        })
        .await;
    assert_eq!(done.state, TaskState::Failed);
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert_eq!(block.reason, "warning");
    let cursor: String = db
        .query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'cursor:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, "4");
    assert!(matches!(
        rig.hub.submit("muse", "next").await,
        Err(Error::RouteDisabled { .. })
    ));
    db.execute_batch("DROP TRIGGER check_order").unwrap();
    rig.hub
        .enable_route("muse", block.changed_ms, block.confirm)
        .await
        .unwrap();
    let next = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([push]))),
            "/chat/history?limit=30" => (
                200,
                history(json!([push,
            {"seq":5,"event_name":"message.assistant","status":"done","display_text":"ok"}])),
            ),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(next.result.as_ref().map(|text| text.raw()), Some("ok"));
}
