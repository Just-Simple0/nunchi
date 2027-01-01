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
        assert!(task.error.unwrap().raw().contains("may have been posted"));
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
        result = fake.hub.wait(&task.id, LIMIT) => result.unwrap(),
    };
    assert!(task.error.unwrap().raw().contains("may have been posted"));
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn split_tasks_fail_without_waiting_for_an_answer() {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let split =
        || Json(json!({"ok": true, "ts": ROOT, "split_message_timestamps": ["999.000001", ROOT]}));
    let (task, _) = Fake::new().await.run(posting(&posts, split), "go").await;
    assert_eq!(task.state, TaskState::Failed);
}

#[tokio::test]
async fn escaped_limit_refuses_before_storage_and_leaves_the_key_free() {
    let fake = Fake::configured(&format!("{CONFIG}slack_call='가&<>🌊'\n")).await;
    let mut prompt = String::from("&<>한🌊");
    let rendered = Outgoing::new(&fake.settings.address(), &prompt).unwrap();
    let overhead = rendered.text.chars().count() - text::escape(&prompt).chars().count();
    prompt.push_str(&"가".repeat(4_000 - rendered.text.chars().count()));
    let key = Some("boundary");
    for over in [format!("{prompt}🌊"), "가".repeat(4_000), "&".repeat(1_000)] {
        let err = fake
            .hub
            .submit_once("dots", &over, key)
            .await
            .err()
            .unwrap();
        let expected = overhead + text::escape(&over).chars().count();
        assert!(
            matches!(err, nunchi_core::Error::TaskTooLong { length, limit: 4_000, .. } if length == expected)
        );
    }
    assert!(events(&fake.hub).await.is_empty());
    let query = nunchi_core::model::TaskQuery {
        limit: 1,
        ..Default::default()
    };
    assert!(fake.hub.tasks(query).await.unwrap().tasks.is_empty());
    let posts = Arc::new(Mutex::new(Vec::new()));
    let seen = posts.clone();
    let router = posting(&posts, accepted).route("/api/conversations.replies", get(async move || {
        Json(json!({"ok": true, "messages": [{"ts":"1000.000002", "user": DOT, "app_id": DOT_APP, "text": format!("ok {}", marker(&seen))}]}))
    }));
    let submitted = fake.hub.submit_once("dots", &prompt, key).await.unwrap();
    assert!(!submitted.existing);
    tokio::select! {
        result = fake.hub.wait(&submitted.task.id, LIMIT) => assert_eq!(result.unwrap().state, TaskState::Completed),
        result = axum::serve(fake.listener, router) => panic!("server stopped: {result:?}"),
    }
    let posts = posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["text"].as_str().unwrap().chars().count(), 4_000);
}
