use super::*;
use crate::muse::{refusal, session::Session};
use nunchi_core::{Error, ipc::Server, ledger_path, model::BlockSource, socket_path};

fn rotate(rig: &Rig) {
    let old = rig.store.get(&rig.account).unwrap().unwrap();
    rig.store
        .set(&rig.account, &old.replace("test-cookie", "second-cookie"))
        .unwrap();
}

#[tokio::test]
async fn login_block_uses_live_daemon_and_survives_refused_write() {
    for refuse in [true, false] {
        let rig = Rig::new("").await;
        let home = rig.home.path();
        let mut daemon = rig.muse.queue.lock().await;
        daemon.begin().await.unwrap();
        let login = Session::new(daemon.settings.clone(), rig.store.clone(), home);
        drop(daemon);
        let path = ledger_path(home);
        if refuse {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER refuse_blocks BEFORE INSERT ON routes
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                )
                .unwrap();
        }
        let server = Server::bind(&socket_path(home)).await.unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
        let scenario = async {
            rig.backend.lock().unwrap().fail = Some((403, String::new()));
            let error = login
                .save("hatch_sess=second-cookie", None)
                .await
                .unwrap_err();
            let block = rig.hub.routes().await.unwrap().remove(0).disabled;
            assert_eq!(
                block.map(|b| b.source),
                Some(if refuse {
                    BlockSource::Marker
                } else {
                    BlockSource::Ledger
                }),
                "{error}"
            );
            assert!(matches!(
                rig.hub.submit("muse", "again").await,
                Err(Error::RouteDisabled { .. })
            ));
            assert!(rig.fake.upgrades.lock().unwrap().is_empty());
            stop.send(()).unwrap();
        };
        super::super::tests::paired(running, scenario)
            .await
            .0
            .unwrap();
    }
}

#[tokio::test]
async fn concurrent_login_and_reply_use_daemon_ledger_only() {
    let rig = Rig::new("").await;
    let home = rig.home.path();
    let server = Server::bind(&socket_path(home)).await.unwrap();
    // A different backing file makes accidental writes to the CLI's ledger observable.
    let active = Ledger::open(&home.join("active.db")).unwrap();
    let hub = Arc::new(Hub::new(active, vec![rig.muse.clone(), Arc::new(crate::Echo)]).unwrap());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let running = server.run(hub.clone(), async { shutdown.await.unwrap() });
    let scenario = async {
        rig.backend.lock().unwrap().fail = Some((403, String::new()));
        let login = rig.muse.queue.lock().await;
        let (result, task) = tokio::join!(
            login.save("hatch_sess=second-cookie", None),
            hub.submit("echo", "other")
        );
        assert_eq!(result.unwrap_err().kind, "forbidden");
        let task = hub
            .wait(&task.unwrap().id, super::super::tests::LIMIT)
            .await
            .unwrap();
        assert_eq!(
            task.result.as_ref().map(|text| text.raw()),
            Some("echo: other")
        );
        assert!(matches!(
            hub.submit("muse", "again").await,
            Err(Error::RouteDisabled { .. })
        ));
        assert!(rig.hub.routes().await.unwrap()[0].disabled.is_none());
        stop.send(()).unwrap();
    };
    super::super::tests::paired(running, scenario)
        .await
        .0
        .unwrap();
}

#[tokio::test]
async fn issuance_change_never_upgrades_or_posts_with_old_credentials() {
    for logout in [true, false] {
        let rig = Rig::new("").await;
        let store = rig.store.clone();
        let account = rig.account.clone();
        rig.backend.lock().unwrap().on_hatch = Some(Box::new(move || {
            if logout {
                assert!(store.delete(&account).unwrap());
            } else {
                let raw = store.get(&account).unwrap().unwrap();
                store
                    .set(&account, &raw.replace("test-cookie", "second-cookie"))
                    .unwrap();
            }
        }));
        let mut posts = 0;
        let done = rig
            .run(|path, b| {
                if path == "/chat/stream" {
                    posts += 1
                }
                normal(path, b)
            })
            .await;
        let upgrades = rig.fake.upgrades.lock().unwrap();
        if logout {
            assert!(upgrades.is_empty());
            assert_eq!(posts, 0);
            assert!(done.error.unwrap().raw().contains("login_required"));
        } else {
            assert_eq!(done.state, TaskState::Completed);
            assert_eq!(posts, 1);
            assert!(
                upgrades
                    .iter()
                    .all(|q| q.contains("auth_token=test-hatch-6&"))
            );
        }
    }
}

#[tokio::test]
async fn session_change_during_baseline_prevents_post() {
    for logout in [true, false] {
        let rig = Rig::new("").await;
        let mut posts = 0;
        let done = rig
            .run(|path, b| {
                match path {
                    "/chat/history?limit=1" if logout => {
                        assert!(rig.store.delete(&rig.account).unwrap())
                    }
                    "/chat/history?limit=1" => rotate(&rig),
                    "/chat/stream" => posts += 1,
                    _ => {}
                }
                normal(path, b)
            })
            .await;
        assert_eq!(posts, 0);
        assert_eq!(done.state, TaskState::Failed);
    }
}

#[tokio::test]
async fn all_turn_credentials_are_masked_after_rotation() {
    let rig = Rig::new("").await;
    let reflected = "test&#45;cookie test\u{200b}-access test&#45;hatch-3 second&#45;cookie second\u{200b}-access test&#45;hatch-6";
    let mut approvals = 0;
    let done=rig.run(|path,b|match path {
        "/chat/stream"=>{rotate(&rig);normal(path,b)}
        "/approvals"=>{
            approvals+=1;
            if approvals==2 {
                (200,json!({"pending":[{"approval_id":"card","status":"pending",
                    "display":{"action_description":reflected},"decision_options":[{"label_text":reflected}]}]}))
            } else {normal(path,b)}
        }
        "/chat/history?limit=30"=>(200,history(json!([
            {"seq":1,"event_name":"message.user","display_text":reflected},
            {"seq":2,"event_name":"message.assistant","status":"done","display_text":reflected,
            "resources":[{"uri":"sandbox://workspace/test&#45;hatch-3.mp4"}]}
        ]))),
        _=>normal(path,b)
    }).await;
    let masked = ["[masked]"; 6].join(" ");
    assert_eq!(
        done.result.unwrap(),
        format!("{masked}\n\nsandbox://workspace/[masked].mp4")
    );
    let events = rig.events().await;
    assert!(events.contains(&(EventKind::Progress, format!("[앱에서 보낸 글] {masked}"))));
    let card = rig.hub.approvals(false).await.unwrap().remove(0);
    assert_eq!(card.question, masked);
    assert_eq!(card.options, [masked]);
}

#[tokio::test]
async fn each_vm_resumes_its_own_cursor_after_switch() {
    let rig = Rig::new("").await;
    rig.backend.lock().unwrap().second_vm = true;
    let old = rig.store.get(&rig.account).unwrap().unwrap();
    let first = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([{"seq":45}]))),
            "/chat/stream" => {
                rotate(&rig);
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert!(first.error.unwrap().raw().contains("VM changed"));
    assert_eq!(
        rig.run(normal).await.result.as_ref().map(|text| text.raw()),
        Some("answer")
    );
    rig.store.set(&rig.account, &old).unwrap();
    let backwards = rig.run(normal).await;
    assert!(backwards.error.unwrap().raw().contains("moved backwards"));
    let returned=rig.run(|path,b|match path {
        "/chat/history?limit=1"=>(200,history(json!([{"seq":46,"event_name":"message.assistant","status":"done","display_text":"late"}]))),
        "/chat/history?limit=30"=>(200,history(json!([{"seq":47,"event_name":"message.assistant","status":"done","display_text":"back"}]))),
        _=>normal(path,b)
    }).await;
    assert_eq!(
        returned.result.as_ref().map(|text| text.raw()),
        Some("back")
    );
    let events = rig.events().await;
    let notes = unstored(&events);
    assert!(
        notes.len() == 1 && notes[0].contains("비서 메시지 1건"),
        "{events:?}"
    );
    assert!(!events.iter().any(|(_, text)| text.contains("late")));
}

#[tokio::test]
async fn non_object_rpc_success_is_scanned_for_stop_signals() {
    let rig = Rig::new("").await;
    let done = rig
        .run(|path, body| match path {
            "/approvals" => (200, json!([{"checkpoint":"required"}])),
            _ => normal(path, body),
        })
        .await;
    assert!(done.error.unwrap().raw().contains("checkpoint"));
    let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
    assert!(block.reason.raw().contains("checkpoint"), "{block:?}");
    for body in ["[1,2]", "7", "\"hello\"", "null", "true"] {
        assert_eq!(
            refusal::response(200, body.as_bytes()).unwrap_err().kind,
            "protocol",
            "{body}"
        );
    }
    assert_eq!(
        refusal::response(200, br#"["account suspended"]"#)
            .unwrap_err()
            .kind,
        "blocked"
    );
    assert!(refusal::response(200, br#"{"message":"warning"}"#).is_ok());
}

#[tokio::test]
async fn inactive_stop_keys_are_not_signals_but_string_values_are() {
    let rig = Rig::new("").await;
    rig.backend.lock().unwrap().session_reply =
        Some(json!({"vm_id":"test-vm","vmName":"server","captcha":false,
        "nested":[{"warning":null,"locked":0,"block":"","strike":[],"restricted":{}}]}));
    assert_eq!(rig.run(normal).await.state, TaskState::Completed);
    assert!(refusal::upgrade(502, br#"{"captcha":false}"#).is_none());
    for active in [
        json!({"warning":1}),
        json!({"data":["account suspended"]}),
        json!({"nested":{"captcha_required":true}}),
    ] {
        assert_eq!(
            refusal::auth_response(200, active.to_string().as_bytes())
                .unwrap_err()
                .kind,
            "blocked"
        );
    }
}
