use super::*;
use tokio::net::UnixListener;

#[tokio::test]
async fn daemon_rejects_v2_before_decoding_or_dispatching_requests() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        for request in [
            r#"{"v":2,"body":{"op":"submitted_count","agent":"responder"}}"#,
            r#"{"body":{"op":"ask","agent":"responder","prompt":"x"},"v":2}"#,
        ] {
            let error = request_error(&socket, request).await;
            assert_eq!(error, "unsupported protocol version 2 (daemon speaks 3)");
        }
        assert!(
            Client::new(socket)
                .history(HistoryQuery::default())
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

#[tokio::test]
async fn client_rejects_v2_before_decoding_removed_reply() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let old_daemon = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        stream
            .write_all(b"{\"v\":2,\"body\":{\"type\":\"submitted_count\",\"data\":1}}\n")
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["v"],
            3
        );
    };
    let (result, ()) = tokio::join!(client.agents(), old_daemon);
    assert!(matches!(
        result,
        Err(Error::VersionMismatch {
            daemon: 2,
            client: 3
        })
    ));
}

/// What `client.agents()` fails with when the daemon answers `body`.
async fn agents_error(body: serde_json::Value) -> Error {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let daemon = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        let reply = format!("{}\n", serde_json::json!({"v": 3, "body": body}));
        stream.write_all(reply.as_bytes()).await.unwrap();
    };
    let (result, ()) = tokio::join!(client.agents(), daemon);
    result.unwrap_err()
}

#[tokio::test]
async fn a_request_an_older_daemon_does_not_know_asks_for_a_restart() {
    for refusal in [
        "unknown field `limit`, expected `all`",
        "unknown variant `tasks`, expected `agents`",
        "unknown field `idempotency_key`, expected `agent` or `prompt`",
        "unknown field `room_id`, expected one of `agent`, `prompt`, `idempotency_key`",
        "unknown field `source_task_id`, expected one of `agent`, `prompt`, `idempotency_key`, `room_id`",
        "unknown variant `create_room`, expected one of `agents`, `ask`",
        "unknown field `run`, expected one of `agent`, `prompt`, `idempotency_key`, `room_id`, `source_task_id`",
        "unknown field `automatic`, expected one of `room_id`, `name`, `agents`, `archived`",
        "unknown variant `stop_run`, expected one of `agents`, `ask`",
    ] {
        let data = format!("malformed request: {refusal}");
        let error = agents_error(serde_json::json!({"type": "error", "data": data})).await;
        assert!(error.to_string().contains("restart the daemon"), "{error}");
        assert!(!error.is_outcome_unknown(), "nothing ran");
    }
    let other = "malformed request: missing field `agent`";
    let error = agents_error(serde_json::json!({"type": "error", "data": other})).await;
    assert_eq!(error.to_string(), other);
}

#[tokio::test]
async fn an_unexpected_reply_is_named_without_its_content() {
    let approval = serde_json::json!({
        "id": "a-1", "task_id": "t-1", "agent": "payer", "key": "card-key-77", "kind": "otp",
        "question": "OTP 987654", "options": [], "state": "pending",
        "created_ms": 1, "updated_ms": 1,
    });
    let error = agents_error(serde_json::json!({"type": "approvals", "data": [approval]})).await;
    assert_eq!(error.to_string(), "protocol: unexpected reply: approvals");
}

/// A daemon built before the optional query fields refuses any it is sent.
#[tokio::test]
async fn an_unset_query_field_is_left_out_of_the_request() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let daemon = async {
        let mut lines = Vec::new();
        for _ in 0..7 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            lines.push(line);
        }
        lines
    };
    let query = HistoryQuery {
        limit: 20,
        ..Default::default()
    };
    let asking = async {
        // Neither is answered; only the bytes sent matter here.
        client.approvals(true).await.unwrap_err();
        client.history(query).await.unwrap_err();
        client.ask("a", "x").await.unwrap_err();
        client.ask_once("a", "x", Some("k")).await.unwrap_err();
        let in_room = AskOptions {
            room_id: Some("r"),
            ..Default::default()
        };
        client.ask_with("a", "x", in_room).await.unwrap_err();
        let passed_on = AskOptions {
            source_task_id: Some("t"),
            ..Default::default()
        };
        client.ask_with("a", "x", passed_on).await.unwrap_err();
        let tasks = TaskQuery {
            limit: 20,
            ..Default::default()
        };
        client.tasks(tasks).await.unwrap_err();
    };
    let (lines, ()) = tokio::join!(daemon, asking);
    assert_eq!(
        lines,
        [
            "{\"v\":3,\"body\":{\"op\":\"approvals\",\"all\":true,\"include_details\":false}}\n",
            "{\"v\":3,\"body\":{\"op\":\"history\",\"agent\":null,\"search\":null,\"limit\":20,\"include_details\":false}}\n",
            "{\"v\":3,\"body\":{\"op\":\"ask\",\"agent\":\"a\",\"prompt\":\"x\"}}\n",
            "{\"v\":3,\"body\":{\"op\":\"ask\",\"agent\":\"a\",\"prompt\":\"x\",\"idempotency_key\":\"k\"}}\n",
            "{\"v\":3,\"body\":{\"op\":\"ask\",\"agent\":\"a\",\"prompt\":\"x\",\"room_id\":\"r\"}}\n",
            "{\"v\":3,\"body\":{\"op\":\"ask\",\"agent\":\"a\",\"prompt\":\"x\",\"source_task_id\":\"t\"}}\n",
            "{\"v\":3,\"body\":{\"op\":\"tasks\",\"agent\":null,\"limit\":20}}\n",
        ]
    );
}

/// What builds without automatic hand-overs write and read stays as it was.
#[test]
fn a_room_that_passes_replies_on_by_hand_looks_as_it_did_before() {
    let old = r#"{"id":"r","name":"trip","agents":["a"],"created_ms":1,"archived_ms":null}"#;
    let room: nunchi_core::room::Room = serde_json::from_str(old).unwrap();
    assert!(!room.relay.automatic && room.run.is_none());
    assert_eq!(serde_json::to_string(&room).unwrap(), old);
    let renamed = RoomChange {
        room_id: "r".into(),
        name: Some("x".into()),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&renamed).unwrap(),
        r#"{"room_id":"r","name":"x"}"#
    );
}
