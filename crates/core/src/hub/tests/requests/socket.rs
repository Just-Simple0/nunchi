//! Request transport and compatibility.
use super::*;
use crate::ipc::{Client, Request, Server};
use crate::request::Refusal;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

mod identity;

#[tokio::test]
async fn two_connections_deliver_one_task_and_return_one_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::socket_path(dir.path());
    let b = agent("b", None);
    let hub = Hub::new(
        Ledger::open(&crate::ledger_path(dir.path())).unwrap(),
        vec![
            agent("a", Some(POLICY)),
            b.clone(),
            agent("c", Some(POLICY)),
        ],
    )
    .unwrap();
    let server = Server::bind(&path).await.unwrap();
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let running = tokio::spawn(server.run(Arc::new(hub), async move { shutdown.await.unwrap() }));
    let client = Client::new(path.clone());
    let other = Client::new(path);
    tokio::time::timeout(Duration::from_secs(10), async {
        assert!(client.set_requester("b", true).await.is_err());
        client.set_requester("a", true).await.unwrap();
        for to in ["a", "unknown"] {
            assert!(matches!(
                client.inbox("a", file(to, "first")).await.unwrap(),
                Outcome::Request(R::Refused(Refusal::InvalidRecipient))
            ));
        }
        let Outcome::Request(R::Request(view)) =
            client.inbox("a", file("b", "first")).await.unwrap()
        else {
            panic!()
        };
        let owner = client.agent_requests(Default::default()).await.unwrap();
        assert_eq!(
            owner.requesters,
            [("a".to_owned(), true), ("c".to_owned(), false)].into()
        );
        let row = &owner.page.requests[0];
        assert_eq!(row.id, view.id);
        assert_eq!(row.requester, "a");
        for id in ["bad", &row.id] {
            assert!(matches!(
                client
                    .inbox("c", Action::Request(A::Get(id.into())))
                    .await
                    .unwrap(),
                Outcome::Request(R::Refused(Refusal::Missing))
            ));
        }
        assert_eq!(
            client
                .decide_request("bad", Decision::Decline)
                .await
                .unwrap(),
            D::Unknown
        );
        let (one, two) = tokio::join!(
            client.decide_request(&row.id, confirm(row)),
            other.decide_request(&row.id, confirm(row))
        );
        let D::Delivered(id) = one.unwrap() else {
            panic!()
        };
        assert_eq!(two.unwrap(), D::Delivered(id.clone()));
        let task = client.wait(&id, Duration::from_secs(5)).await.unwrap();
        let Decision::Confirm { shown, .. } = confirm(row) else {
            panic!()
        };
        assert!(task.prompt == shown && task.room.is_none() && task.source.is_none());
        assert_eq!(task.state, TaskState::Completed);
        let Outcome::Request(R::Request(view)) = client
            .inbox("a", Action::Request(A::Get(row.id.clone())))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert!(view.answer.as_ref().map(|text| text.raw()) == Some("done"));
        assert_eq!(
            client
                .tasks(TaskQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .unwrap()
                .tasks
                .len(),
            1
        );
        stop.send(()).unwrap();
        running.await.unwrap().unwrap();
        assert_eq!(b.sends.load(SeqCst), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn switch_off_is_atomic_and_declines_only_waiting_requests_of_that_sender() {
    let rig = Rig::new().await;
    let hub = &rig.hub;
    let D::Delivered(id) = rig.decide(confirm(&rig.row)).await else {
        panic!()
    };
    for key in ["next", "last"] {
        hub.inbox("a".into(), file("b", key)).await.unwrap();
    }
    rig.db.execute_batch("INSERT INTO request_senders VALUES('c',1);
        CREATE TRIGGER refuse BEFORE UPDATE OF state ON agent_requests BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
    rig.hub
        .ledger
        .file(
            crate::request::NewRequest {
                requester: "c",
                recipient: "b",
                text: "test",
                idempotency_key: "one",
            },
            |_| true,
            now_ms(),
        )
        .unwrap();
    assert!(hub.set_requester("a".into(), false).await.is_err());
    assert!(
        hub.agent_requests(Default::default())
            .await
            .unwrap()
            .requesters["a"]
    );
    rig.db.execute_batch("DROP TRIGGER refuse").unwrap();
    hub.set_requester("a".into(), false).await.unwrap();
    let owner = hub.agent_requests(Default::default()).await.unwrap();
    assert!(!owner.requesters["a"]);
    assert_eq!(owner.page.requests.len(), 4);
    for r in owner.page.requests {
        if r.id == rig.row.id {
            assert_eq!(r.task_id.as_ref(), Some(&id))
        } else if r.requester == "a" {
            assert_eq!(
                hub.decide_request(r.id.clone(), confirm(&r)).await.unwrap(),
                D::Declined
            )
        } else {
            assert_eq!(r.state, crate::request::RequestState::Pending)
        }
    }
    assert_eq!(
        hub.wait(&id, Duration::from_secs(5)).await.unwrap().state,
        TaskState::Completed
    );
}

#[tokio::test]
async fn inbox_task_names_authenticated_requester_and_old_json_still_reads() {
    let old = r#"{"task":{"id":"old","text":"x","state":"submitted","claims":0}}"#;
    assert!(matches!(
        serde_json::from_str::<Outcome>(old).unwrap(),
        Outcome::Task {
            requester: None,
            ..
        }
    ));
    let rig = Rig::new().await;
    let hub = Hub::new(
        Ledger::open(&crate::ledger_path(rig._dir.path())).unwrap(),
        vec![agent("a", Some(POLICY)), agent("b", Some(POLICY))],
    )
    .unwrap();
    let D::Delivered(id) = hub
        .decide_request(rig.row.id.clone(), confirm(&rig.row))
        .await
        .unwrap()
    else {
        panic!()
    };
    let plain = hub.submit("b", "plain").await.unwrap();
    for (id, expected) in [(id, Some("a")), (plain.id, None)] {
        let Outcome::Task { requester, .. } = hub.inbox("b".into(), Action::Get(id)).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(requester.as_deref(), expected);
    }
}

#[tokio::test]
async fn older_daemon_reports_outdated_and_spoofed_sender_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::socket_path(dir.path());
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let old = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["body"]["op"],
            "agent_requests"
        );
        stream.write_all(b"{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"malformed request: unknown variant `agent_requests`\"}}\n").await.unwrap();
    };
    let client = Client::new(path);
    let (answer, ()) = tokio::join!(client.agent_requests(Default::default()), old);
    assert!(matches!(answer, Err(crate::Error::DaemonOutdated)));
    for json in [
        r#"{"op":"inbox","agent":"a","action":{"request":{"file":{"to":"b","text":"x","from":"c","idempotency_key":"k"}}}}"#,
        r#"{"op":"agent_requests","extra":true}"#,
    ] {
        assert!(
            serde_json::from_str::<Request>(json)
                .unwrap_err()
                .to_string()
                .contains("unknown field")
        );
    }
}
