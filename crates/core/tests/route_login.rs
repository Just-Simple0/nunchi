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

/// What a daemon of this protocol version answered before it knew `disable_route`.
const OLDER_DAEMON: &str = "malformed request: unknown variant `disable_route`, expected one of \
    `agents`, `ask`, `status`, `wait`, `history`, `inbox`, `approvals`, `routes`, `enable_route` \
    at line 1 column 21";

#[tokio::test]
async fn route_login_retries_stopping_old_and_closed_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let listener = UnixListener::bind(socket_path(home)).unwrap();
    let server = async move {
        for message in [
            Some(Error::ShuttingDown.to_string()),
            Some(OLDER_DAEMON.into()),
            None,
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            assert!(
                !ledger_path(home).exists(),
                "a second writer opened the ledger while a daemon still answered"
            );
            if let Some(message) = message {
                let reply =
                    serde_json::json!({"v":PROTOCOL_VERSION,"body":Reply::Error(message.into())});
                stream
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    };
    let scenario = async {
        let login = block_login(home, "demo", "warning");
        tokio::pin!(login);
        tokio::select! {
            result = &mut login => panic!("gave up while a daemon still answered: {result:?}"),
            () = server => {}
        }
        assert_eq!(login.await.unwrap(), BlockSource::Ledger);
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
