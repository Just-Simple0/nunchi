use super::*;
use nunchi_core::ledger_path;
use rusqlite::Connection;

#[tokio::test]
async fn omitted_rotation_still_updates_the_pin_and_is_not_repeated() {
    let rig = Rig::new("").await;
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    let old = "00".repeat(32);
    let mut sent_batch = false;
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=30" if !sent_batch => {
                sent_batch = true;
                let changed = db
                    .execute(
                        "UPDATE provider_state SET value=?1 WHERE key LIKE 'pin:sha256:%'",
                        [&old],
                    )
                    .unwrap();
                assert_eq!(changed, 1);
                let events = (1..=2048)
                    .map(|seq| {
                        json!({"seq":seq,"event_name":"message.user",
                    "display_text":"progress"})
                    })
                    .collect();
                (200, history(Value::Array(events)))
            }
            "/chat/history?limit=30" => (
                200,
                history(json!([{"seq":2049,"event_name":"message.assistant",
                    "status":"done","display_text":"first answer"}])),
            ),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(done.result.as_deref(), Some("first answer"));
    assert!(
        rig.events()
            .await
            .iter()
            .any(|(kind, text)| *kind == EventKind::Progress
                && text.starts_with("[생략한 진행 기록]"))
    );
    let pin = || -> String {
        db.query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'pin:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let current: String = rig.fake.public.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(pin(), current);
    let next = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (
                200,
                history(json!([{"seq":2049,"event_name":"message.user"}])),
            ),
            "/chat/history?limit=30" => (
                200,
                history(
                    json!([{"seq":2050,"event_name":"message.assistant","status":"done",
                    "display_text":"answer"}]),
                ),
            ),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(next.state, TaskState::Completed);
    assert_eq!(pin(), current);
    let rotations: Vec<_> = rig
        .events()
        .await
        .into_iter()
        .filter(|(kind, text)| *kind == EventKind::Progress && text.starts_with("서버 키 회전"))
        .collect();
    assert!(rotations.is_empty(), "{rotations:?}");
}

#[tokio::test]
async fn refused_rotation_event_leaves_the_old_pin_for_the_next_task() {
    let rig = Rig::new("").await;
    let path = ledger_path(rig.home.path());
    let old = "00".repeat(32);
    Ledger::open(&path)
        .unwrap()
        .set_provider_state("muse", "pin:test-vm", &old)
        .unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON events WHEN NEW.text LIKE '서버 키 회전%'
         BEGIN SELECT RAISE(ABORT,'event refused'); END;",
    )
    .unwrap();
    let pin = || -> String {
        db.query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'pin:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let mut posts = 0;
    let done = rig
        .run(|path, b| {
            posts += usize::from(path == "/chat/stream");
            normal(path, b)
        })
        .await;
    assert_eq!((pin(), posts), (old.clone(), 0));
    assert!(done.error.unwrap().contains("event refused"));

    db.execute_batch("DROP TRIGGER refuse").unwrap();
    assert_eq!(rig.run(normal).await.state, TaskState::Completed);
    let current: String = rig.fake.public.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(pin(), current);
    let rotations = rig.events().await;
    let rotations: Vec<_> = rotations
        .iter()
        .filter(|(_, text)| text.starts_with("서버 키 회전"))
        .collect();
    assert_eq!(rotations.len(), 1, "{rotations:?}");
}

#[tokio::test]
async fn warning_only_in_follow_up_history_blocks_and_is_acknowledged_once() {
    let rig = Rig::new("").await;
    let path = ledger_path(rig.home.path());
    Ledger::open(&path)
        .unwrap()
        .set_provider_state("muse", "cursor:test-vm", "1")
        .unwrap();
    let db = Connection::open(path).unwrap();
    let push = json!({"seq":2,"event_name":"message.assistant","message_id":"p",
        "reply_to_message_id":"p","display_text":"warning"});
    let reply = json!({"seq":4,"event_name":"message.assistant","message_id":"a",
        "reply_to_message_id":"u","status":"done","display_text":"answer"});
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([reply]))),
            "/chat/history?limit=30" => (200, history(json!([push, reply]))),
            "/chat/stream" => panic!("send after follow-up warning"),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(done.state, TaskState::Failed);
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert!(block.reason.contains("warning"), "{}", block.reason);
    let cursor = || -> String {
        db.query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'cursor:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(cursor(), "2");
    assert!(
        !rig.events()
            .await
            .iter()
            .any(|(kind, text)| *kind == EventKind::Progress && text.contains("warning"))
    );
    rig.hub
        .enable_route("muse", block.changed_ms, block.confirm)
        .await
        .unwrap();
    let mut posts = 0;
    let next = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([reply]))),
            "/chat/history?limit=30" if posts == 0 => (200, history(json!([push, reply]))),
            "/chat/history?limit=30" => (
                200,
                history(json!([push, reply,
                    {"seq":5,"event_name":"message.assistant","status":"done","display_text":"ok"}])),
            ),
            "/chat/stream" => {
                posts += 1;
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(next.result.as_deref(), Some("ok"));
    assert_eq!(posts, 1);
}
