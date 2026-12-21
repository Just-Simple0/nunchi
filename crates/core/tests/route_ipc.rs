use std::sync::Arc;
use std::time::Duration;

use nunchi_core::ipc::{OfflineLedger, Request, Server, block_login};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{BlockSource, Transport};
use nunchi_core::{ledger_path, socket_path};

#[test]
fn round2_ipc_has_no_enable_operation() {
    assert!(
        serde_json::from_str::<Request>(r#"{"op":"enable_route","agent":"demo","changed_ms":1}"#)
            .is_err()
    );
}

#[tokio::test]
async fn round2_offline_block_waits_for_lock_and_survives_start() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let socket = socket_path(home);
    let held = OfflineLedger::try_open(home).unwrap().unwrap();
    assert!(Server::bind(&socket).await.is_err());
    let block = block_login(home, "demo", "warning");
    tokio::pin!(block);
    tokio::time::pause();
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut block)
            .await
            .is_err()
    );
    assert!(
        held.ledger()
            .route_block("demo", Transport::Private)
            .unwrap()
            .is_none()
    );
    drop(held);
    tokio::time::resume();
    assert_eq!(block.await.unwrap(), BlockSource::Ledger);
    let server = Server::bind(&socket).await.unwrap();
    assert!(OfflineLedger::try_open(home).unwrap().is_none());
    let ledger = Ledger::open(&ledger_path(home)).unwrap();
    assert!(
        ledger
            .create_task_on("demo", Transport::Private, "probe")
            .unwrap_err()
            .is_route_disabled()
    );
    let hub = nunchi_core::hub::Hub::new(ledger, vec![]).unwrap();
    server.run(Arc::new(hub), async {}).await.unwrap();
}
