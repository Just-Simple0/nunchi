use super::*;
use nunchi_core::model::{ApprovalKind, ApprovalOutcome};
use nunchi_core::provider::ApprovalRequest;
use serde_json::{Value, json};
use tokio::net::UnixListener;

async fn recorded(request: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let task = ledger.create_task("responder", "visible shared").unwrap();
    let key = "private-key shared";
    let card = ProviderEvent::Approval(ApprovalRequest {
        key: key.into(),
        kind: ApprovalKind::Card,
        question: "private-question shared".into(),
        options: vec!["private-option".into()],
    });
    ledger.record(&task.id, &card).unwrap();
    let resolved = ProviderEvent::ApprovalResolved {
        key: key.into(),
        outcome: ApprovalOutcome::Answered,
    };
    ledger.record(&task.id, &resolved).unwrap();
    ledger
        .record(&task.id, &ProviderEvent::Reply("done".into()))
        .unwrap();
    let mut reply = Value::Null;
    exercise(server, ledger, async {
        reply = request_json(&socket, request).await;
    })
    .await;
    reply
}

#[tokio::test]
async fn details_old_approval_request_gets_only_metadata() {
    let reply = recorded(r#"{"v":3,"body":{"op":"approvals","all":true}}"#).await;
    assert!(!reply.to_string().contains("private-"));
    let row = &reply["body"]["data"][0];
    assert_eq!(reply["body"]["type"], "approval_summaries");
    assert_eq!(row["option_count"], 1);
    assert_eq!(row["state"], "answered");
    assert_eq!(row["kind"], "card");
    assert_eq!(row["agent"], "responder");
    for field in ["id", "task_id", "created_ms", "updated_ms"] {
        assert!(!row[field].is_null(), "{field}");
    }
    assert!(serde_json::from_value::<nunchi_core::model::Approval>(row.clone()).is_err());
}

#[tokio::test]
async fn details_old_history_request_keeps_events_without_their_text() {
    let reply =
        recorded(r#"{"v":3,"body":{"op":"history","agent":null,"search":null,"limit":20}}"#).await;
    assert!(!reply.to_string().contains("private-"));
    let events = &reply["body"]["data"];
    assert_eq!(events[0]["text"], "visible shared");
    for (i, kind) in [(1, "approval"), (2, "approval_resolved")] {
        assert_eq!(events[i]["kind"], kind);
        assert!(events[i]["text"].is_null());
        assert!(serde_json::from_value::<nunchi_core::model::Event>(events[i].clone()).is_err());
    }
}

#[tokio::test]
async fn details_search_skips_hidden_matches_before_limit() {
    let reply =
        recorded(r#"{"v":3,"body":{"op":"history","agent":null,"search":"shared","limit":1}}"#)
            .await;
    assert_eq!(reply["body"]["data"][0]["text"], "visible shared");
    let old = recorded(r#"{"v":3,"body":{"op":"history","agent":null,"search":"private","limit":20,"exclude_kinds":["approval","approval_resolved"]}}"#).await;
    assert_eq!(old["body"]["data"], json!([]));
}

#[tokio::test]
async fn summaries_reject_full_replies_from_older_builds() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let daemon = async {
        for reply in [
            r#"{"v":3,"body":{"type":"approvals","data":[{"id":"a","task_id":"t","agent":"responder","key":"private-key","kind":"card","question":"private-question","options":["private-option"],"state":"pending","created_ms":1,"updated_ms":1}]}}"#,
            r#"{"v":3,"body":{"type":"history","data":[{"seq":1,"task_id":"t","agent":"responder","kind":"approval","text":"private-question","ts_ms":1}]}}"#,
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            stream
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    };
    let queries = async {
        assert!(matches!(
            client.approvals(true).await,
            Err(Error::DaemonOutdated)
        ));
        assert!(matches!(
            client.history(HistoryQuery::default()).await,
            Err(Error::DaemonOutdated)
        ));
    };
    timeout(LIMIT, async { tokio::join!(queries, daemon) })
        .await
        .unwrap();
}

#[tokio::test]
async fn details_explicit_request_returns_the_recorded_fields() {
    let approvals =
        recorded(r#"{"v":3,"body":{"op":"approvals","all":true,"include_details":true}}"#).await;
    let card = &approvals["body"]["data"][0];
    assert_eq!(card["question"], "private-question shared");
    assert_eq!(card["options"], json!(["private-option"]));
    assert_eq!(card["key"], "private-key shared");
    let history = recorded(
        r#"{"v":3,"body":{"op":"history","search":"private","limit":2,"include_details":true}}"#,
    )
    .await;
    let events = &history["body"]["data"];
    assert_eq!(events[0]["text"], "private-question shared");
    assert!(
        events[1]["text"]
            .as_str()
            .unwrap()
            .contains("private-key shared")
    );
}
