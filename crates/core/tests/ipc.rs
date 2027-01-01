use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    AskOptions, Capabilities, Delivery, EventKind, HistoryQuery, TaskQuery, TaskState, Transport,
};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use nunchi_core::room::{NewRoom, RoomChange, RoomQuery};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::time::timeout;

#[path = "ipc/details.rs"]
mod details;
#[path = "ipc/version.rs"]
mod version;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

struct Responder;

async fn exercise(server: Server, ledger: Ledger, scenario: impl Future<Output = ()>) {
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Responder)]).unwrap());
    let (stop, shutdown) = oneshot::channel();
    timeout(LIMIT, async {
        let (result, ()) =
            tokio::join!(server.run(hub, async { shutdown.await.unwrap() }), async {
                scenario.await;
                stop.send(()).unwrap();
            });
        result.unwrap();
    })
    .await
    .expect("IPC scenario timed out");
}

async fn request_json(socket: &Path, request: &str) -> serde_json::Value {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).await.unwrap();
    assert!(reply.ends_with('\n'));
    serde_json::from_str(&reply).unwrap()
}

async fn request_error(socket: &Path, request: &str) -> String {
    let json = request_json(socket, request).await;
    assert_eq!(json["body"]["type"], "error");
    json["body"]["data"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn unknown_fields_are_rejected_before_submit() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        for request in [
            r#"{"v":3,"body":{"op":"ask","agent":"responder","prompt":"x","files":["a"]}}"#,
            r#"{"v":3,"body":{"op":"ask","agent":"responder","prompt":"x"},"files":[]}"#,
            r#"{"v":3,"body":{"op":"agents","files":[]}}"#,
            r#"{"v":3,"body":{"op":"history","limit":1,"files":[]}}"#,
        ] {
            let error = request_error(&socket, request).await;
            assert!(
                error.contains("unknown field") && error.contains("files"),
                "{error}"
            );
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
async fn oversized_request_never_dispatches_valid_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        let ask = r#"{"v":3,"body":{"op":"ask","agent":"responder","prompt":"x"}}"#;
        let error = request_error(
            &socket,
            &format!("{ask}{}", " ".repeat((1 << 20) - ask.len())),
        )
        .await;
        assert!(error.contains("request exceeds 1048576 bytes"), "{error}");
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
async fn oversized_history_returns_complete_error() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let task = ledger.create_task("responder", "short").unwrap();
    ledger
        .record(&task.id, &ProviderEvent::Reply("\0".repeat(3 << 20).into()))
        .unwrap();
    exercise(server, ledger, async {
        let client = Client::new(socket);
        assert!(matches!(client.history(HistoryQuery::default()).await,
            Err(Error::Remote(message)) if message == "history reply exceeds 16777216 bytes; narrow the history query: lower the limit or add a search term"));
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_bind_keeps_winner_reachable() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let bind = || {
        let socket = socket.clone();
        let barrier = Arc::clone(&barrier);
        tokio::spawn(async move {
            barrier.wait().await;
            Server::bind(&socket).await
        })
    };
    let (a, b) = tokio::join!(bind(), bind());
    let server = match (a.unwrap(), b.unwrap()) {
        (Ok(server), Err(Error::DaemonRunning)) | (Err(Error::DaemonRunning), Ok(server)) => server,
        _ => panic!("expected a single lock owner"),
    };
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        assert_eq!(
            Client::new(socket.clone()).agents().await.unwrap()[0].id,
            "responder"
        );
    })
    .await;
    assert!(!socket.try_exists().unwrap());
    Server::bind(&socket).await.unwrap();
}

#[async_trait]
impl Provider for Responder {
    fn id(&self) -> &str {
        "responder"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Reply(
            format!("received: {}", task.prompt.raw()).into(),
        ))
    }
}

#[tokio::test]
async fn client_round_trip_and_exclusive_socket_lifetime() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Responder)]).unwrap());
    let server = Server::bind(&socket).await.unwrap();
    let (stop, shutdown) = oneshot::channel();
    let running = tokio::spawn(server.run(hub, async move { shutdown.await.unwrap() }));
    let client = Client::new(socket.clone());

    timeout(LIMIT, async {
        let agents = client.agents().await.unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "responder");
        assert!(Server::bind(&socket).await.is_err());

        let task = client.ask("responder", "안녕\nhello").await.unwrap();
        let done = client.wait(&task.id, LIMIT).await.unwrap();
        assert_eq!(done.id, task.id);
        assert_eq!(done.state, TaskState::Completed);
        assert_eq!(
            done.result.as_ref().map(|text| text.raw()),
            Some("received: 안녕\nhello")
        );
        let events = client
            .history(HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| e.task_id == task.id && e.kind == EventKind::Reply)
        );
        assert!(matches!(
            client.status("missing").await,
            Err(Error::Remote(_))
        ));

        stop.send(()).unwrap();
        running.await.unwrap().unwrap();
        assert!(!socket.try_exists().unwrap());
        let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
        assert_eq!(ledger.task(&task.id).unwrap().unwrap(), done);
        assert_eq!(
            ledger
                .history(&HistoryQuery {
                    limit: 10,
                    ..Default::default()
                })
                .unwrap()
                .into_iter()
                .map(|event| event.map_text(Some))
                .collect::<Vec<_>>(),
            events
        );
    })
    .await
    .expect("IPC round trip or shutdown timed out");
}

#[tokio::test]
async fn bind_preserves_regular_file_at_socket_path() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    std::fs::write(&socket, b"keep").unwrap();
    assert!(Server::bind(&socket).await.is_err());
    assert_eq!(std::fs::read(socket).unwrap(), b"keep");
}

#[tokio::test(start_paused = true)]
async fn stale_socket_is_reclaimed_but_shutdown_preserves_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let server = Server::bind(&socket).await.unwrap();
    std::fs::rename(&socket, dir.path().join("original.sock")).unwrap();
    let replacement = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
    timeout(Duration::from_secs(2), server.run(hub, async {}))
        .await
        .unwrap()
        .unwrap();
    assert!(socket.try_exists().unwrap());
    drop(replacement);
}

#[tokio::test]
async fn a_reply_cut_short_is_a_lost_connection_not_another_protocol() {
    for reply in ["", "{\"v\":"] {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("cut.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let daemon = async {
            let (read, mut write) = listener.accept().await.unwrap().0.into_split();
            let mut request = String::new();
            BufReader::new(read).read_line(&mut request).await.unwrap();
            write.write_all(reply.as_bytes()).await.unwrap();
        };
        let client = Client::new(socket.clone());
        let (answer, ()) = timeout(LIMIT, async {
            tokio::join!(client.ask("pickle", "once"), daemon)
        })
        .await
        .unwrap();
        assert!(
            matches!(&answer, Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof),
            "{answer:?}"
        );
    }
}

#[tokio::test]
async fn socket_distinguishes_an_uncertain_commit_from_a_refused_insert() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let path = nunchi_core::ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE bad(id TEXT REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER deferred AFTER INSERT ON tasks
         BEGIN INSERT INTO bad VALUES('missing'); END;
         CREATE TRIGGER immediate BEFORE INSERT ON tasks WHEN NEW.prompt='abort'
         BEGIN SELECT RAISE(ABORT,'ledger commit outcome unknown: misleading'); END;",
    )
    .unwrap();
    exercise(server, ledger, async {
        let client = Client::new(socket);
        for (prompt, unknown) in [("abort", false), ("hi", true)] {
            let err = client.ask("responder", prompt).await.unwrap_err();
            assert!(matches!(err, Error::Remote(_)));
            assert_eq!(err.is_outcome_unknown(), unknown, "{err}");
        }
        db.execute_batch("DROP TRIGGER deferred").unwrap();
        client.ask("responder", "hi").await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn rooms_are_made_changed_and_sent_from_over_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        let client = Client::new(socket);
        let new = |agent: &str| NewRoom {
            id: "r".into(),
            name: "부산 여행".into(),
            agents: vec![agent.into()],
        };
        let unknown = client.create_room(new("nobody")).await.unwrap_err();
        assert_eq!(unknown.to_string(), "unknown agent `nobody`");
        let (one, two) = tokio::join!(
            client.create_room(new("responder")),
            client.create_room(new("responder"))
        );
        assert_eq!(one.unwrap(), two.unwrap());
        let in_room = AskOptions {
            room_id: Some("r"),
            ..Default::default()
        };
        let sent = client.ask_with("responder", "x", in_room).await.unwrap();
        assert_eq!(sent.task.room.unwrap().name, "부산 여행");
        let archive = RoomChange {
            room_id: "r".into(),
            archived: Some(true),
            ..Default::default()
        };
        client.change_room(archive).await.unwrap();
        assert!(client.ask_with("responder", "x", in_room).await.is_err());
        let open = client.rooms(RoomQuery::default()).await.unwrap();
        assert!(open.rooms.is_empty());
        let all = TaskQuery {
            limit: 10,
            ..Default::default()
        };
        assert_eq!(client.tasks(all).await.unwrap().tasks.len(), 1);
    })
    .await;
}
