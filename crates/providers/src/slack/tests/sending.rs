use tokio::io::AsyncReadExt;

use super::*;

#[tokio::test]
async fn unconfirmed_post_is_never_sent_again() {
    let error = |code: &str| json!({"ok": false, "error": code}).to_string();
    for (status, body) in [
        (500, String::new()),
        (503, error("service_unavailable")),
        (200, error("internal_error")),
        (200, error("fatal_error")),
        (200, "not json".into()),
        (200, json!({"ok": true}).to_string()),
    ] {
        let posts = Arc::new(Mutex::new(Vec::new()));
        let status = StatusCode::from_u16(status).unwrap();
        let router = posting(&posts, move || (status, body.clone()));
        let (task, hub) = Fake::new().await.run(router, "go").await;
        assert!(task.error.unwrap().contains("may have been posted"));
        assert_eq!(posts.lock().unwrap().len(), 1);
        assert_eq!(events(&hub).await[1].0, EventKind::Failed);
    }
}

#[tokio::test]
async fn dropped_connection_after_the_post_is_not_retried() {
    let fake = Fake::new().await;
    let task = fake.hub.submit("dots", "go").await.unwrap();
    let mut requests = 0;
    let server = async {
        loop {
            let (mut stream, _) = fake.listener.accept().await.unwrap();
            assert_ne!(stream.read(&mut [0; 4096]).await.unwrap(), 0);
            requests += 1;
        }
    };
    let task = tokio::select! {
        () = server => unreachable!(),
        result = fake.hub.wait(&task.id, Duration::from_secs(20)) => result.unwrap(),
    };
    assert!(task.error.unwrap().contains("may have been posted"));
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn split_or_oversized_tasks_fail_without_waiting_for_an_answer() {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let split =
        || Json(json!({"ok": true, "ts": ROOT, "split_message_timestamps": ["999.000001", ROOT]}));
    let (task, _) = Fake::new().await.run(posting(&posts, split), "go").await;
    assert_eq!(task.state, TaskState::Failed);
    posts.lock().unwrap().clear();
    // 1,000 characters, but five times that once escaped.
    for prompt in ["가".repeat(4_000), "&".repeat(1_000)] {
        let router = posting(&posts, accepted);
        let (task, _) = Fake::new().await.run(router, &prompt).await;
        assert!(task.error.unwrap().contains("nothing was sent"));
        assert!(posts.lock().unwrap().is_empty());
    }
}
