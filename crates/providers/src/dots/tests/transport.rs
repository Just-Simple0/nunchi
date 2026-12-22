use super::*;
use tokio::io::AsyncReadExt;

#[tokio::test]
async fn lost_post_response_reuses_task_id_and_stops_after_three_retries() {
    let fake = Fake::new("").await;
    let task = fake.hub.submit("dots", "go").await.unwrap();
    let mut bodies = Vec::new();
    let server = async {
        loop {
            let (mut stream, _) = fake.listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            loop {
                assert_ne!(stream.read_buf(&mut bytes).await.unwrap(), 0);
                if let Some(index) = bytes.windows(4).position(|b| b == b"\r\n\r\n")
                    && let Ok(body) = serde_json::from_slice::<Value>(&bytes[index + 4..])
                {
                    bodies.push(body);
                    break;
                }
            }
            drop(stream);
        }
    };
    tokio::select! {
        () = server => panic!("server stopped"),
        result = fake.hub.wait(&task.id, Duration::from_secs(5)) => assert!(result.unwrap().state.is_terminal()),
    }
    assert_eq!(bodies.len(), 4);
    for body in bodies {
        assert_eq!(body["idempotency_key"], task.id);
        assert_eq!(body["metadata"]["nunchi_task"], task.id);
    }
}

#[tokio::test]
async fn missing_api_key_records_setup_instructions_on_the_task() {
    let home = tempfile::tempdir().unwrap();
    let dots = Dots::new(parse(""), Arc::new(MemoryStore::default()), home.path());
    let hub = Hub::new(
        Ledger::open(Path::new(":memory:")).unwrap(),
        vec![Arc::new(dots)],
    )
    .unwrap();
    let task = hub.submit("dots", "go").await.unwrap();
    let result = hub.wait(&task.id, Duration::from_secs(5)).await.unwrap();
    assert_eq!(result.state, nunchi_core::model::TaskState::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("dots keys not found: run nunchi dots serve first")
    );
}

#[tokio::test]
async fn refused_connection_reports_stopped_sidecar() {
    let fake = Fake::new("").await;
    drop(fake.listener);
    let task = fake.hub.submit("dots", "go").await.unwrap();
    let result = fake
        .hub
        .wait(&task.id, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(result.error.as_deref(), Some("dots-bridge is not running"));
}
