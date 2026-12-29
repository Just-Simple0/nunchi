use super::*;
use serde_json::json;
use tokio::net::UnixStream;

#[tokio::test]
async fn raw_file_rejects_spoofed_senders_and_only_the_inbox_agent_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::socket_path(dir.path());
    let hub = Hub::new(
        Ledger::open(&crate::ledger_path(dir.path())).unwrap(),
        vec![
            agent("a", Some(POLICY)),
            agent("b", None),
            agent("c", Some(POLICY)),
        ],
    )
    .unwrap();
    let server = Server::bind(&path).await.unwrap();
    let client = Client::new(path.clone());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let running = server.run(Arc::new(hub), async { shutdown.await.unwrap() });
    let scenario = async {
        // Both must be enabled: a switch must not mask a forged sender.
        for sender in ["a", "c"] {
            client.set_requester(sender, true).await.unwrap();
        }
        for extra in [Some("requester"), Some("from"), None] {
            let mut file = json!({"to":"b","text":"test","idempotency_key":"first"});
            if let Some(field) = extra {
                file[field] = json!("c");
            }
            let frame = json!({"v":3,"body":{"op":"inbox","agent":"a",
                "action":{"request":{"file":file}}}});
            let mut stream = UnixStream::connect(&path).await.unwrap();
            stream
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).await.unwrap();
            let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
            let owner = client.agent_requests(Default::default()).await.unwrap();
            if let Some(field) = extra {
                assert!(owner.page.requests.is_empty(), "stored forged {field}");
                assert_eq!(reply["body"]["type"], "error");
                assert!(
                    reply["body"]["data"]
                        .as_str()
                        .unwrap()
                        .contains("unknown field")
                );
                continue;
            }
            let crate::ipc::Reply::Inbox(Outcome::Request(R::Request(filed))) =
                serde_json::from_value(reply["body"].clone()).unwrap()
            else {
                panic!()
            };
            assert_eq!(owner.page.requests.len(), 1);
            let row = &owner.page.requests[0];
            assert_eq!(row.requester, "a");
            assert_eq!(row.id, filed.id);
            let get = || Action::Request(A::Get(filed.id.clone()));
            assert!(matches!(client.inbox("a", get()).await.unwrap(),
                Outcome::Request(R::Request(view)) if view.id == filed.id));
            assert!(matches!(
                client.inbox("c", get()).await.unwrap(),
                Outcome::Request(R::Refused(Refusal::Missing))
            ));
        }
        stop.send(()).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}
