use super::*;
use tokio::net::UnixListener;

#[tokio::test]
async fn daemon_rejects_v2_before_decoding_or_dispatching_requests() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    exercise(server, ledger, async {
        for request in [
            r#"{"v":2,"body":{"op":"submitted_count","agent":"responder"}}"#,
            r#"{"body":{"op":"ask","agent":"responder","prompt":"x"},"v":2}"#,
        ] {
            let error = request_error(&socket, request).await;
            assert_eq!(error, "unsupported protocol version 2 (daemon speaks 3)");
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
async fn client_rejects_v2_before_decoding_removed_reply() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let old_daemon = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        stream
            .write_all(b"{\"v\":2,\"body\":{\"type\":\"submitted_count\",\"data\":1}}\n")
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["v"],
            3
        );
    };
    let (result, ()) = tokio::join!(client.agents(), old_daemon);
    assert!(matches!(
        result,
        Err(Error::VersionMismatch {
            daemon: 2,
            client: 3
        })
    ));
}

/// A daemon built before the optional query fields refuses any it is sent.
#[tokio::test]
async fn an_unset_query_field_is_left_out_of_the_request() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let client = Client::new(socket);
    let daemon = async {
        let mut lines = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            lines.push(line);
        }
        lines
    };
    let query = HistoryQuery {
        limit: 20,
        ..Default::default()
    };
    let asking = async {
        // Neither is answered; only the bytes sent matter here.
        client.approvals(true).await.unwrap_err();
        client.history(query).await.unwrap_err();
    };
    let (lines, ()) = tokio::join!(daemon, asking);
    assert_eq!(
        lines,
        [
            "{\"v\":3,\"body\":{\"op\":\"approvals\",\"all\":true}}\n",
            "{\"v\":3,\"body\":{\"op\":\"history\",\"agent\":null,\"search\":null,\"limit\":20}}\n",
        ]
    );
}
