use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

#[tokio::test]
async fn public_socket_parent_blocks_tasks_and_subscriptions_before_connect() {
    use std::os::unix::fs::PermissionsExt;
    for custom in [false, true] {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let extra = if custom {
            format!(
                "bridge_socket='{}/custom/bridge-test.sock'",
                home.path().display()
            )
        } else {
            String::new()
        };
        let s = settings(home.path(), &extra);
        let parent = s.socket.parent().unwrap();
        nunchi_core::prepare_home(parent).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&s.socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let store = Arc::new(MemoryStore::default());
        Keys::load_or_create(store.as_ref(), home.path(), &s).unwrap();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dots = Arc::new(Dots::new(s, store, home.path()));
        let hub = Hub::new(
            Ledger::open(Path::new(":memory:")).unwrap(),
            vec![dots.clone()],
        )
        .unwrap();
        let task = hub.submit("dots", "private").await.unwrap();
        let result = hub.wait(&task.id, LIMIT).await.unwrap();
        let expected = "dots socket parent must be owned by the current user with mode 0700";
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(result.error.as_ref().map(|text| text.raw()), Some(expected));
        assert!(
            matches!(dots.subscriptions().await, Err(ProviderError::Failed(e)) if e == expected)
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test]
async fn subscriptions_use_the_authenticated_unix_socket() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let s = settings(home.path(), "");
    nunchi_core::prepare_home(&s.directory).unwrap();
    let listener = UnixListener::bind(&s.socket).unwrap();
    let store = Arc::new(MemoryStore::default());
    Keys::load_or_create(store.as_ref(), home.path(), &s).unwrap();
    let auth = format!(
        "Bearer {}",
        keys::api_key(store.as_ref(), home.path(), &s).unwrap()
    );
    let dots = Dots::new(s, store, home.path());
    let app = Router::new().route("/api/subscriptions", get(async move |headers: HeaderMap| {
        assert!(headers["authorization"] == auth);
        Json(json!({"subscriptions":[{"id":"sub_1","channel":"work","expires_at":"2026-12-23T00:00:00Z"}]}))
    }));
    let rows = tokio::select! {
        result = dots.subscriptions() => result.unwrap(),
        result = axum::serve(listener, app) => panic!("server stopped: {result:?}"),
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "sub_1");
    assert_eq!(rows[0].channel, "work");
    assert_eq!(rows[0].expires_at, "2026-12-23T00:00:00Z");
}

#[tokio::test]
async fn missing_default_socket_never_contacts_the_funnel_port() {
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let s = settings(
        home.path(),
        &format!("bridge_port={}", tcp.local_addr().unwrap().port()),
    );
    nunchi_core::prepare_home(&s.directory).unwrap();
    let store = Arc::new(MemoryStore::default());
    Keys::load_or_create(store.as_ref(), home.path(), &s).unwrap();
    let dots = Dots::new(s, store, home.path());
    let hub = Hub::new(
        Ledger::open(Path::new(":memory:")).unwrap(),
        vec![Arc::new(dots)],
    )
    .unwrap();
    let task = hub.submit("dots", "private request").await.unwrap();
    let result = hub.wait(&task.id, LIMIT).await.unwrap();
    // No pending TCP connection at all, even if the client already hung up.
    assert_eq!(
        tcp.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        result.error.as_ref().map(|text| text.raw()),
        Some("dots-bridge is not running")
    );
}

#[tokio::test]
async fn bridge_redirect_never_reaches_target() {
    let (tx, rx) = mpsc::channel(1);
    let router = Router::new()
        .route(
            "/api/messages",
            post(async || (StatusCode::FOUND, [("location", "/target")])),
        )
        .route(
            "/target",
            axum::routing::any(async move || {
                tx.try_send(()).unwrap();
                StatusCode::OK
            }),
        );
    let (task, _) = Fake::new("").await.run(router, "go").await;
    assert_eq!(rx.len(), 0);
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("dots-bridge returned HTTP 302")
    );
}

#[tokio::test]
async fn http_responses_are_not_retried_or_echoed() {
    let conflict = |code: &str| json!({"code":code,"message":"private error body"}).to_string();
    for (status, body, expected) in [
        (
            401,
            "private error body".into(),
            "dots-bridge rejected the API key: restart nunchi dots serve",
        ),
        (
            503,
            "private error body".into(),
            "dots-bridge returned HTTP 503",
        ),
        (
            409,
            conflict("no_subscription"),
            "no active dots subscription: ask the dot to subscribe to app.message.created",
        ),
        (
            409,
            conflict("idempotency_conflict"),
            "dots-bridge returned HTTP 409: idempotency_conflict",
        ),
        (
            409,
            conflict("subscription_required"),
            "dots-bridge returned HTTP 409: subscription_required",
        ),
        (409, conflict("bad\ncode"), "dots-bridge returned HTTP 409"),
        (
            409,
            conflict(&"a".repeat(65)),
            "dots-bridge returned HTTP 409",
        ),
        (
            409,
            "private error body".into(),
            "dots-bridge returned HTTP 409",
        ),
        (
            409,
            "x".repeat((4 << 20) + 1),
            "dots-bridge response too large",
        ),
    ] {
        let (tx, rx) = mpsc::channel(8);
        let router = Router::new().route(
            "/api/messages",
            post(async move || {
                tx.try_send(()).unwrap();
                (StatusCode::from_u16(status).unwrap(), body)
            }),
        );
        let (task, _) = Fake::new("").await.run(router, "go").await;
        assert_eq!(task.error.as_ref().map(|text| text.raw()), Some(expected));
        assert_eq!(rx.len(), 1);
    }
}

async fn request_line(stream: &mut UnixStream) -> String {
    let mut bytes = Vec::new();
    loop {
        assert_ne!(stream.read_buf(&mut bytes).await.unwrap(), 0);
        let Some(index) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8(bytes[..index].to_vec()).unwrap();
        let length = head
            .lines()
            .find_map(|line| {
                let lower = line.to_ascii_lowercase();
                lower
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        if bytes.len() >= index + 4 + length {
            return head.lines().next().unwrap().to_owned();
        }
    }
}

#[tokio::test]
async fn dropped_status_request_retries_on_a_fresh_connection() {
    let fake = Fake::new("").await;
    let task = fake.hub.submit("dots", "go").await.unwrap();
    let mut dropped = false;
    let server = async {
        loop {
            let (mut stream, _) = fake.listener.accept().await.unwrap();
            let line = request_line(&mut stream).await;
            let (status, body) = if line.starts_with("POST ") {
                (
                    "202 Accepted",
                    json!({"request_id":"req_1","delivery_status":"accepted"}),
                )
            } else if line.contains("/responses") {
                (
                    "200 OK",
                    json!({"messages":[{"kind":"reply","sequence":1,"text":"done"}]}),
                )
            } else if !dropped {
                dropped = true;
                continue;
            } else {
                (
                    "200 OK",
                    json!({"delivery_status":"accepted","reply_status":"pending"}),
                )
            };
            let body = body.to_string();
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
        }
    };
    let result = tokio::select! {
        () = server => panic!("server stopped"),
        result = fake.hub.wait(&task.id, LIMIT) => result.unwrap(),
    };
    assert_eq!(result.result.as_ref().map(|text| text.raw()), Some("done"));
}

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
        result = fake.hub.wait(&task.id, LIMIT) => assert!(result.unwrap().state.is_terminal()),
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
    let result = hub.wait(&task.id, LIMIT).await.unwrap();
    assert_eq!(result.state, nunchi_core::model::TaskState::Failed);
    assert_eq!(
        result.error.as_ref().map(|text| text.raw()),
        Some("dots keys not found: run nunchi dots serve first")
    );
}

#[tokio::test]
async fn refused_connection_reports_stopped_sidecar() {
    let fake = Fake::new("").await;
    drop(fake.listener);
    let task = fake.hub.submit("dots", "go").await.unwrap();
    let result = fake.hub.wait(&task.id, LIMIT).await.unwrap();
    assert_eq!(
        result.error.as_ref().map(|text| text.raw()),
        Some("dots-bridge is not running")
    );
}
