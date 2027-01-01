use super::*;
use nunchi_core::{
    ipc::{Client, Server},
    ledger_path,
    model::BlockSource,
    socket_path,
};

#[tokio::test]
async fn elided_login_signal_is_idempotent_even_on_memory_recovery() {
    for memory in [false, true] {
        let rig = Rig::new("").await;
        let home = rig.home.path();
        let db = rusqlite::Connection::open(ledger_path(home)).unwrap();
        if memory {
            db.execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON routes
                BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )
            .unwrap();
        }
        let server = Server::bind(&socket_path(home)).await.unwrap();
        let client = Client::new(socket_path(home));
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let scenario = async {
            let login = rig.muse.queue.lock().await;
            let reject = async |status, body: &str| {
                rig.backend.lock().unwrap().fail = Some((status, body.into()));
                assert!(login.save("hatch_sess=second-cookie", None).await.is_err());
            };
            for status in [
                300, 301, 302, 303, 304, 305, 307, 308, 401, 403, 423, 429, 451,
            ] {
                reject(status, "").await;
            }
            for word in [
                "banned",
                "block",
                "restrict",
                "captcha",
                "warning",
                "locked",
                "disabled",
                "terminated",
                "strike",
                "violation",
                "정지",
                "제한",
                "차단",
                "경고",
                "checkpoint",
            ] {
                reject(403, word).await;
            }
            let old = client.routes().await.unwrap().remove(0).disabled.unwrap();
            let nested = r#"{"nested":{"suspended":true}}"#;
            reject(403, nested).await;
            let seen = client.routes().await.unwrap().remove(0).disabled.unwrap();
            assert!(seen.changed_ms > old.changed_ms);
            assert!(
                seen.reason.raw().ends_with("(+4 more)"),
                "{}",
                seen.reason.shown()
            );
            assert!(
                client
                    .enable_route("muse", old.changed_ms, old.confirm)
                    .await
                    .is_err()
            );
            if memory {
                assert_eq!(seen.source, BlockSource::Marker);
                db.execute_batch("DROP TRIGGER refuse").unwrap();
            }
            reject(403, nested).await;
            let saved = client.routes().await.unwrap().remove(0).disabled.unwrap();
            assert_eq!(saved.source, BlockSource::Ledger);
            assert_eq!(saved.reason, seen.reason);
            assert_eq!(saved.changed_ms, seen.changed_ms);
            assert!(
                client
                    .enable_route("muse", seen.changed_ms, seen.confirm)
                    .await
                    .unwrap()
                    .disabled
                    .is_none()
            );
            assert_eq!(rig.count("/api/auth/check"), 30);
            stop.send(()).unwrap();
        };
        let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
        super::super::tests::paired(running, scenario)
            .await
            .0
            .unwrap();
    }
}
