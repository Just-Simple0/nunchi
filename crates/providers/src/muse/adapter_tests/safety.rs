use super::*;
use nunchi_core::{Error, ledger_path};
use rusqlite::Connection;

#[tokio::test]
async fn warning_survives_cursor_write_past_deadline() {
    let rig = Rig::new("max_wait_secs=25").await;
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    db.execute_batch(
        "CREATE TRIGGER check_order BEFORE INSERT ON provider_state
         WHEN NEW.key LIKE 'cursor:%' AND NEW.value='2'
         AND NOT EXISTS (SELECT 1 FROM routes WHERE enabled=0)
         BEGIN SELECT RAISE(ABORT,'cursor before block'); END;",
    )
    .unwrap();
    let locked = tokio::sync::Notify::new();
    let mut posts = 0;
    let task = rig.run(|path, b| {
        if path == "/chat/history?limit=30" {
            db.execute_batch("BEGIN IMMEDIATE").unwrap();
            locked.notify_one();
            return (
                200,
                history(json!([{"seq":2,"event_name":"message.assistant",
                "message_id":"p","reply_to_message_id":"p","display_text":"warning"}])),
            );
        }
        posts += usize::from(path == "/chat/stream");
        normal(path, b)
    });
    let release = async {
        locked.notified().await;
        let _turn = rig.muse.queue.lock().await;
        assert_eq!(rig.muse.latch.reason().as_deref(), Some("warning"));
        leap(Duration::from_secs(26));
        db.execute_batch("COMMIT").unwrap();
    };
    let (done, ()) = super::super::tests::paired(task, release).await;
    assert_eq!(done.state, TaskState::Failed);
    assert_eq!(
        rig.hub
            .routes()
            .await
            .unwrap()
            .remove(0)
            .disabled
            .unwrap()
            .reason,
        "warning"
    );
    let cursor: String = db
        .query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'cursor:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, "2");
    assert!(matches!(
        rig.hub.submit("muse", "next").await,
        Err(Error::RouteDisabled { .. })
    ));
    assert_eq!(rig.fake.upgrades.lock().unwrap().len(), 2);
    assert_eq!(posts, 1);
}

#[tokio::test]
async fn reflected_vm_credentials_never_reach_storage_or_diagnostics() {
    for secret in ["test-cookie", "test-access", "test-hatch-3"] {
        let rig = Rig::new("").await;
        rig.backend.lock().unwrap().session_reply = Some(json!({"vm_id":format!("vm-{secret}")}));
        let done = rig.run(normal).await;
        assert_eq!(
            done.error.as_ref().map(|text| text.raw()),
            Some("protocol: invalid VM id")
        );
        assert!(
            !serde_json::to_string(&(done, rig.events().await))
                .unwrap()
                .contains(secret)
        );
        let db = Connection::open(ledger_path(rig.home.path())).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM provider_state", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(rig.fake.upgrades.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn hashed_state_resumes_legacy_pin_and_cursor() {
    let rig = Rig::new("").await;
    let ledger = Ledger::open(&ledger_path(rig.home.path())).unwrap();
    ledger
        .set_provider_state("muse", "pin:test-vm", &"00".repeat(32))
        .unwrap();
    ledger
        .set_provider_state("muse", "cursor:test-vm", "5")
        .unwrap();
    let done = rig.run(normal).await;
    assert!(done.error.unwrap().raw().contains("moved backwards"));
    assert!(
        rig.events()
            .await
            .iter()
            .any(|(_, text)| text.starts_with("서버 키 회전 0000000000000000"))
    );
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    let count: i64 = db.query_row("SELECT count(*) FROM provider_state WHERE key LIKE '%:sha256:%' AND key NOT LIKE '%test-vm%'", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn reply_budget_survives_approval_changes() {
    let rig = Rig::new("").await;
    let mut seq = 0;
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=30" if seq < 6 => {
                seq += 1;
                (
                    200,
                    history(
                        json!([{"seq":seq,"event_name":"message.assistant","status":"done",
                "display_text":"a".repeat(180_000)}]),
                    ),
                )
            }
            "/approvals" if seq % 2 == 1 => (
                200,
                json!({"pending":[{"approval_id":"ask","status":"pending"}]}),
            ),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(seq, 6);
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("Muse reply budget exceeded")
    );
}

#[tokio::test]
async fn oversized_progress_and_excess_files_fail_before_recording() {
    for (event, reason) in [
        (
            json!({"seq":1,"event_name":"message.user","display_text":"a".repeat(256*1024)}),
            "Muse event exceeds 256 KiB",
        ),
        (
            json!({"seq":1,"event_name":"message.assistant","status":"done",
                "resources":vec![json!({"uri":"sandbox://workspace/a"});1025]}),
            "Muse reply budget exceeded",
        ),
    ] {
        let rig = Rig::new("").await;
        let done = rig
            .run(|path, b| match path {
                "/chat/history?limit=30" => (200, history(json!([event]))),
                _ => normal(path, b),
            })
            .await;
        assert_eq!(done.error.as_ref().map(|text| text.raw()), Some(reason));
        assert!(
            !rig.events()
                .await
                .iter()
                .any(|(kind, _)| matches!(kind, EventKind::Progress | EventKind::Reply))
        );
    }
}

#[tokio::test]
async fn oversized_history_and_approval_heads_fail_before_post() {
    for target in ["/chat/history?limit=1", "/approvals"] {
        let rig = Rig::new("").await;
        let done = rig
            .run(|path, b| {
                assert_ne!(path, "/chat/stream");
                if path == target {
                    return (200, Value::String("a".repeat(4 * 1024 * 1024)));
                }
                normal(path, b)
            })
            .await;
        assert_eq!(
            done.error.as_ref().map(|text| text.raw()),
            Some("protocol: RPC body exceeds route limit")
        );
    }
}

#[tokio::test]
async fn unavailable_post_is_never_replayed() {
    for status in [502, 503] {
        let rig = Rig::new("").await;
        let mut posts = 0;
        let done = rig
            .run(|path, b| {
                if path == "/chat/stream" {
                    posts += 1;
                    if posts == 1 {
                        return (status, json!({}));
                    }
                }
                normal(path, b)
            })
            .await;
        assert_eq!(posts, 1);
        assert_eq!(rig.count("/api/hatch/vm/wake"), 0);
        assert!(done.error.unwrap().raw().contains("vm_unavailable"));
    }
}

const MAYBE_SENT: &str = "may have been sent";

#[tokio::test]
async fn post_failure_after_the_frame_left_says_it_may_have_been_sent() {
    for (reply, blocked) in [
        ((200, json!([1])), None),
        ((200, json!({"ok":false})), None),
        ((502, json!({})), None),
        ((403, json!({})), Some("forbidden: HTTP 403")),
    ] {
        let rig = Rig::new("").await;
        let done = rig
            .run(|path, b| match path {
                "/chat/stream" => reply.clone(),
                _ => normal(path, b),
            })
            .await;
        let error = done.error.unwrap();
        assert!(error.raw().contains(MAYBE_SENT), "{reply:?}: {error:?}");
        // The route's reason is about the account, not about this one task.
        let block = rig.hub.routes().await.unwrap().remove(0).disabled;
        assert_eq!(block.as_ref().map(|b| b.reason.raw()), blocked);
        if let Some(reason) = blocked {
            // A task that passed the hub before the route went off must not be sent.
            let racing = run(&hub(&rig.muse)).await.error.unwrap();
            assert!(
                racing.raw().ends_with(&format!("not sent: {reason}")),
                "{racing:?}"
            );
        }
    }
}

#[tokio::test]
async fn post_without_an_answer_says_it_may_have_been_sent() {
    let rig = Rig::new("").await;
    let posted = tokio::sync::Notify::new();
    let task = rig.hub.submit("muse", "question").await.unwrap();
    let silent = async {
        loop {
            rig.fake
                .serve(0, |_, req| {
                    if req.path == "/chat/stream" {
                        posted.notify_one();
                        return vec![];
                    }
                    vec![FrameKind::Response(ApplicationResponse {
                        status: 200,
                        body: normal(&req.path, &req.body).1.to_string().into_bytes(),
                        end_body: true,
                        ..Default::default()
                    })]
                })
                .await;
        }
    };
    let expire = async {
        posted.notified().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(41)).await;
        tokio::time::resume();
        std::future::pending::<()>().await;
    };
    let done = tokio::select! {
        done = rig.hub.wait(&task.id, Duration::from_secs(120)) => done.unwrap(),
        () = silent => unreachable!(),
        () = expire => unreachable!(),
    };
    let error = done.error.unwrap();
    assert!(
        error.raw().contains("timeout") && error.raw().contains(MAYBE_SENT),
        "{error:?}"
    );
}

#[tokio::test]
async fn failure_before_the_post_frame_does_not_say_it_may_have_been_sent() {
    // The second one fails in the call that would post, after other requests were answered.
    for logout in [false, true] {
        let rig = Rig::new("").await;
        let done = rig
            .run(|path, b| match path {
                "/chat/history?limit=1" if logout => {
                    assert!(rig.store.delete(&rig.account).unwrap());
                    normal(path, b)
                }
                "/chat/history?limit=1" => (500, json!({})),
                "/chat/stream" => panic!("sent"),
                _ => normal(path, b),
            })
            .await;
        let error = done.error.unwrap();
        assert!(!error.raw().contains(MAYBE_SENT), "{error:?}");
    }
}

#[tokio::test]
async fn login_timeout_preserves_original_block_reason() {
    let rig = Rig::new("").await;
    rig.backend.lock().unwrap().fail = Some((403, String::new()));
    let listener =
        tokio::net::UnixListener::bind(nunchi_core::socket_path(rig.home.path())).unwrap();
    let session = rig.muse.queue.lock().await;
    let stalled = async {
        let (_stream, _) = listener.accept().await.unwrap();
        leap(Duration::from_secs(11));
        std::future::pending::<()>().await;
    };
    let error = tokio::select! {
        result = session.save("hatch_sess=second-cookie", None) => result.unwrap_err(),
        () = stalled => unreachable!(),
    };
    assert!(error.to_string().contains("forbidden: HTTP 403"));
    assert!(error.to_string().contains("block was not recorded"));
}

#[tokio::test]
async fn non_json_or_oversized_auth_success_disables_route() {
    for body in [
        "<html>sign in</html>".into(),
        format!("{{}}{}", " ".repeat(1024 * 1024)),
    ] {
        let rig = Rig::new("").await;
        rig.backend.lock().unwrap().fail = Some((200, body));
        let done = run(&rig.hub).await;
        assert!(done.error.unwrap().raw().contains("forbidden"));
        assert!(rig.hub.routes().await.unwrap()[0].disabled.is_some());
    }
}
