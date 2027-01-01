use super::*;
use nunchi_core::{Error, ledger_path, model::Transport};

#[tokio::test]
async fn logout_during_gateway_wake_prevents_upgrade_retry() {
    let rig = Rig::new("").await;
    let server = async {
        rig.fake.refuse(StatusCode::BAD_GATEWAY).await;
        rig.store.delete(&rig.account).unwrap();
        rig.fake
            .serve(0, |_, _| panic!("retried with stale credentials"))
            .await
    };
    tokio::select! {
        done = run(&rig.hub) => assert!(done.error.unwrap().raw().contains("login_required")),
        _ = server => panic!("unexpected connection after logout"),
    }
}

#[tokio::test]
async fn auth_challenge_blocks_before_missing_token_or_vm_retry() {
    for path in ["/api/auth/check", "/api/session"] {
        for (body, word) in [
            (json!({"captcha_required":true}), "captcha"),
            (
                json!({"data":{"warning":"계정 정지 private detail"}}),
                "warning",
            ),
        ] {
            let rig = Rig::new("").await;
            if path == "/api/session" {
                rig.backend.lock().unwrap().session_reply = Some(body);
            } else {
                rig.backend.lock().unwrap().fail = Some((200, body.to_string()));
            }
            let done = rig.run(normal).await;
            assert_eq!(rig.count(path), 1);
            assert_eq!(rig.count("/api/hatch/token"), 0);
            let route = rig.hub.routes().await.unwrap().remove(0);
            assert_eq!(
                route.disabled.map(|b| b.reason),
                Some(format!("blocked: {word}").into()),
                "{done:?}"
            );
            assert!(matches!(
                rig.hub.submit("muse", "again").await,
                Err(Error::RouteDisabled { .. })
            ));
        }
    }
}

#[tokio::test]
async fn login_block_survives_restart_and_rejects_cached_daemon() {
    let rig = Rig::new("").await;
    let mut session = rig.muse.queue.lock().await;
    session.begin().await.unwrap();
    rig.backend.lock().unwrap().fail = Some((403, String::new()));
    assert_eq!(
        session
            .save("hatch_sess=second-cookie", None)
            .await
            .unwrap_err()
            .kind,
        "forbidden"
    );
    drop(session);
    assert!(
        rig.store
            .get(&rig.account)
            .unwrap()
            .unwrap()
            .contains("test-cookie")
    );
    assert!(matches!(
        rig.hub.submit("muse", "again").await,
        Err(Error::RouteDisabled { .. })
    ));
    let ledger = Ledger::open(&ledger_path(rig.home.path())).unwrap();
    let restarted = Hub::new(ledger, vec![rig.muse.clone()]).unwrap();
    assert!(matches!(
        restarted.submit("muse", "again").await,
        Err(Error::RouteDisabled { .. })
    ));
    let block = restarted
        .routes()
        .await
        .unwrap()
        .remove(0)
        .disabled
        .unwrap();
    assert_eq!(block.reason, "forbidden: HTTP 403");
    restarted
        .enable_route("muse", block.changed_ms, block.confirm)
        .await
        .unwrap();
    rig.backend.lock().unwrap().fail = None;
    assert_eq!(rig.run(normal).await.state, TaskState::Completed);
}

#[tokio::test]
async fn external_block_stops_an_admitted_task_before_poll() {
    let rig = Rig::new("").await;
    let ledger = Ledger::open(&ledger_path(rig.home.path())).unwrap();
    let mut posted = false;
    let done = rig
        .run(|path, b| {
            assert!(!posted, "unexpected RPC after route block");
            if path == "/chat/stream" {
                posted = true;
                ledger
                    .disable_route("muse", Transport::Private, "forbidden")
                    .unwrap();
            }
            normal(path, b)
        })
        .await;
    assert!(posted);
    assert_eq!(done.state, TaskState::Failed);
    assert!(done.error.unwrap().raw().contains("disabled"));
}

#[tokio::test]
async fn normalized_secrets_never_reach_history_or_approval_fields() {
    let rig = Rig::new("").await;
    let secret = "hatch_sess=test&#45;cookie test\u{200b}-access test&#45;hatch-3 test&#45;cookie";
    let mut polls = 0;
    let done=rig.run(|path,b|match path {
        "/approvals"=>{
            polls+=1;
            if polls==2 {
                (200,json!({"pending":[{"approval_id":"card","status":"pending",
                    "display":{"action_description":secret},"decision_options":[{"label_text":secret}]}]}))
            } else {normal(path,b)}
        }
        "/chat/history?limit=30"=>(200,history(json!([
            {"seq":1,"event_name":"message.user","display_text":secret},
            {"seq":2,"event_name":"message.assistant","status":"done","display_text":secret}
        ]))),
        _=>normal(path,b)
    }).await;
    let masked = "hatch_sess=[masked] [masked] [masked] [masked]";
    assert_eq!(done.result.as_ref().map(|text| text.raw()), Some(masked));
    let events = rig.events().await;
    assert!(events.contains(&(EventKind::Progress, format!("[앱에서 보낸 글] {masked}"))));
    let card = rig.hub.approvals(false).await.unwrap().remove(0);
    assert_eq!(card.question, masked);
    assert_eq!(card.options, [masked]);
    assert!(!events.iter().any(|(_, text)| text.contains("test-")));
}

#[tokio::test]
async fn polling_observes_logout_and_relogin_without_crossing_vms() {
    for (logout, other_vm) in [(true, false), (false, false), (false, true)] {
        let rig = Rig::new("").await;
        rig.backend.lock().unwrap().second_vm = other_vm;
        let mut polls = 0;
        let done = rig
            .run(|path, b| {
                if path == "/chat/stream" {
                    if logout {
                        assert!(rig.store.delete(&rig.account).unwrap());
                    } else {
                        let raw = rig.store.get(&rig.account).unwrap().unwrap();
                        rig.store
                            .set(&rig.account, &raw.replace("test-cookie", "second-cookie"))
                            .unwrap();
                    }
                }
                if path == "/chat/history?limit=30" {
                    polls += 1
                }
                normal(path, b)
            })
            .await;
        if logout || other_vm {
            assert_eq!(polls, 0);
            assert!(done.error.unwrap().raw().contains(if logout {
                "login_required"
            } else {
                "VM changed"
            }));
        } else {
            assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("answer"));
        }
        assert_eq!(rig.count("/api/auth/check"), if logout { 1 } else { 2 });
    }
}

#[tokio::test]
async fn previous_stream_is_counted_once_and_is_not_the_current_reply() {
    let rig = Rig::new("max_wait_secs=25").await;
    let partial =
        json!({"seq":5,"event_name":"message.assistant","status":"","display_text":"partial"});
    let mut polls = 0;
    let first = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([{"seq":4}]))),
            "/chat/history?limit=30" => {
                polls += 1;
                // The first poll has been read once a second one comes.
                if polls == 2 {
                    leap(Duration::from_secs(25));
                }
                (200, history(json!([partial])))
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(polls, 2);
    assert_eq!(first.error.as_ref().map(|text| text.raw()), Some("timeout"));
    let mut sent = false;
    let second=rig.run(|path,b|match path {
        "/chat/stream"=>{sent=true;normal(path,b)}
        "/chat/history?limit=1"=>(200,history(json!([partial]))),
        "/chat/history?limit=30" if !sent=>(200,history(json!([partial]))),
        "/chat/history?limit=30"=>(200,history(json!([
            {"seq":5,"event_name":"message.assistant","status":"done","display_text":"late"},
            {"seq":6,"event_name":"message.assistant","status":"done","display_text":"current"}
        ]))),
        _=>normal(path,b)
    }).await;
    assert_eq!(
        second.result.as_ref().map(|text| text.raw()),
        Some("current")
    );
    let events = rig.events().await;
    let notes = unstored(&events);
    assert!(
        notes.len() == 1 && notes[0].contains("비서 메시지 1건"),
        "{events:?}"
    );
    assert!(!events.iter().any(|(_, text)| text.contains("late")));
}
