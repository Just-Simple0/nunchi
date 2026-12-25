use nunchi_core::{
    Error,
    hub::Hub,
    ipc::{Client, PROTOCOL_VERSION, Reply, Server, block_login},
    ledger::Ledger,
    ledger_path,
    model::{BlockSource, Transport},
    socket_path,
};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

#[tokio::test]
async fn route_login_retries_stopping_old_and_closed_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let listener = UnixListener::bind(socket_path(home)).unwrap();
    let server = async move {
        for message in [
            Some(Error::ShuttingDown.to_string()),
            Some("malformed request: unknown op".into()),
            None,
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            if let Some(message) = message {
                let reply = serde_json::json!({"v":PROTOCOL_VERSION,"body":Reply::Error(message)});
                stream
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    };
    let scenario = async {
        let (result, ()) = tokio::join!(block_login(home, "demo", "warning"), server);
        assert_eq!(result.unwrap(), BlockSource::Ledger);
        let ledger = Ledger::open(&ledger_path(home)).unwrap();
        assert_eq!(
            ledger
                .route_block("demo", Transport::Private)
                .unwrap()
                .unwrap()
                .reason,
            "warning"
        );
    };
    tokio::time::timeout(LIMIT, scenario).await.unwrap();
}

#[tokio::test]
async fn disable_route_accepts_only_bounded_ascii_ids() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let hub = Arc::new(Hub::new(Ledger::open(&ledger_path(dir.path())).unwrap(), vec![]).unwrap());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        for id in ["", "a b", "a.b", "한", "name\n", &"a".repeat(65)] {
            let error = client.disable_route(id, "warning").await.unwrap_err();
            assert!(error.to_string().contains("protocol: invalid agent id"));
        }
        let id = "aB0-".repeat(15) + "_xY9";
        assert!(
            client
                .disable_route(&id, "warning")
                .await
                .unwrap()
                .disabled
                .is_some()
        );
        stop.send(()).unwrap();
    };
    let running = server.run(hub, async { shutdown.await.unwrap() });
    tokio::time::timeout(LIMIT, async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}
