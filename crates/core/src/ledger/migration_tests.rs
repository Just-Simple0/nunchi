use super::*;

#[test]
fn refuses_a_future_ledger_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let future = MIGRATIONS.len() + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={future};"))
        .unwrap();
    assert!(matches!(
        Ledger::open(&path),
        Err(Error::Config(reason)) if reason.contains("newer") && reason.contains(&future.to_string())
    ));
}

#[test]
fn v3_index_collision_rolls_back_schema_and_preserves_v2_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&format!(
        "{SCHEMA_V1}{SCHEMA_V2} PRAGMA user_version=2;
         CREATE INDEX tasks_queue ON tasks(created_ms);"
    ))
    .unwrap();
    let old = insert_task(&conn, "alpha", "before upgrade").unwrap();
    drop(conn);

    assert!(matches!(Ledger::open(&path), Err(Error::Ledger(_))));
    let conn = Connection::open(&path).unwrap();
    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
    assert_eq!(load_task(&conn, &old.id).unwrap().as_ref(), Some(&old));
    let partial: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('inbox','inbox_due','inbox_receipts')",
        [], |row| row.get(0)
    ).unwrap();
    assert_eq!(partial, 0);

    conn.execute_batch("DROP INDEX tasks_queue;").unwrap();
    drop(conn);
    let upgraded = Ledger::open(&path).unwrap();
    assert_eq!(upgraded.task(&old.id).unwrap(), Some(old));
}
