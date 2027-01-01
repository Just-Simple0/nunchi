use super::*;

#[tokio::test]
async fn escaped_replies_reach_the_ledger_at_the_decoded_limit() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let policy = Policy {
        max_reply_bytes: 173_397,
        ..POLICY
    };
    let adapter = Adapter {
        id: "alpha".into(),
        policy,
        check_in: None,
    };
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(adapter)]).unwrap());
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = tokio::join!(
        server.run(hub.clone(), async { shutdown.await.unwrap() }),
        async {
            exercise(Client::new(socket), policy, async |p| {
                for pattern in ["\"\\\u{1}", "\u{1}"] {
                    let task = hub.submit("alpha", "size").await.unwrap();
                    let url = format!("{}/v1/tasks/{}", p.base, task.id);
                    let post =
                        |action: &str| p.http.post(format!("{url}/{action}")).bearer_auth(&p.value);
                    let claim = post("claim").json(&json!({})).send().await.unwrap();
                    let lease = &claim.headers()[LEASE];
                    let reply = |text: &str| {
                        post("reply").header(LEASE, lease).json(&json!({
                            "text":text, "final":true, "idempotency_key":"\u{1}".repeat(256)
                        }))
                    };
                    let text = pattern.repeat(policy.max_reply_bytes / pattern.len());
                    assert_eq!(text.len(), policy.max_reply_bytes);
                    let oversized = format!("{text}\u{1}");
                    assert_eq!(reply(&oversized).send().await.unwrap().status(), 413);
                    assert_eq!(reply(&text).send().await.unwrap().status(), 200);
                    let saved = hub.task(&task.id).await.unwrap();
                    assert!(saved.result.as_ref().map(|text| text.raw()) == Some(text.as_str()));
                }
            })
            .await;
            stop.send(()).unwrap();
        }
    );
    result.unwrap();
}
