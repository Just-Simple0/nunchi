use super::*;
use nunchi_core::ledger_path;
use rusqlite::Connection;

fn seed_pin(rig: &Rig) -> (Ledger, Connection) {
    let path = ledger_path(rig.home.path());
    let ledger = Ledger::open(&path).unwrap();
    ledger
        .set_provider_state("muse", "pin:test-vm", &"00".repeat(32))
        .unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER raw_insert BEFORE INSERT ON provider_state WHEN NEW.key LIKE '%test-vm%'
         BEGIN SELECT RAISE(ABORT,'raw insert'); END;
         CREATE TRIGGER raw_update BEFORE UPDATE ON provider_state WHEN NEW.key LIKE '%test-vm%'
         BEGIN SELECT RAISE(ABORT,'raw update'); END;",
    )
    .unwrap();
    (ledger, db)
}

#[tokio::test]
async fn strict_legacy_pin_mismatch_blocks_without_post() {
    let rig = Rig::new("strict_pin=true").await;
    let (ledger, _) = seed_pin(&rig);
    let done = rig.run(|path, _| panic!("unexpected RPC: {path}")).await;
    assert_eq!(done.state, TaskState::Failed);
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert_eq!(block.reason, "pin_mismatch");
    assert_eq!(
        ledger.provider_state("muse", "pin:test-vm").unwrap(),
        Some("00".repeat(32))
    );
}

#[tokio::test]
async fn failed_pin_migration_retries_without_raw_vm_writes() {
    let rig = Rig::new("").await;
    let (ledger, db) = seed_pin(&rig);
    db.execute_batch(
        "CREATE TRIGGER fail_hash BEFORE INSERT ON provider_state WHEN NEW.key LIKE 'pin:sha256:%'
         BEGIN SELECT RAISE(ABORT,'hash write failed'); END;",
    )
    .unwrap();
    let done = rig.run(|path, _| panic!("unexpected RPC: {path}")).await;
    assert!(done.error.unwrap().raw().contains("hash write failed"));
    let legacy = || ledger.provider_state("muse", "pin:test-vm").unwrap();
    assert_eq!(legacy(), Some("00".repeat(32)));
    db.execute_batch("DROP TRIGGER fail_hash").unwrap();
    assert_eq!(rig.run(normal).await.state, TaskState::Completed);
    assert_eq!(legacy(), Some("00".repeat(32)));
    assert_eq!(
        ledger.provider_state("muse", "cursor:test-vm").unwrap(),
        None
    );
    let saved: String = db
        .query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'pin:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let expected: String = rig.fake.public.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(saved, expected);
    assert!(
        rig.events()
            .await
            .iter()
            .any(|(_, text)| text.starts_with("서버 키 회전 0000000000000000"))
    );
}
