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

/// A ledger as the first release left it: a finished task with its events.
const V1_ROWS: &str = "
INSERT INTO tasks VALUES ('t-1', 'alpha', '맛집 찾아줘', 'completed', '식당 세 곳', NULL, 10, 20);
INSERT INTO events (task_id, kind, text, ts_ms) VALUES
    ('t-1', 'submitted', '맛집 찾아줘', 10), ('t-1', 'reply', '식당 세 곳', 20);
PRAGMA user_version=1;
";

#[test]
fn v1_ledger_upgrades_with_its_tasks_and_searchable_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("{SCHEMA_V1}{V1_ROWS}"))
        .unwrap();

    let ledger = Ledger::open(&path).unwrap();
    let version: u32 = ledger
        .lock()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version as usize, MIGRATIONS.len());
    let task = ledger.task("t-1").unwrap().unwrap();
    assert_eq!(
        (task.agent.as_str(), task.state, task.result.as_deref()),
        ("alpha", TaskState::Completed, Some("식당 세 곳"))
    );
    assert_eq!((task.created_ms, task.updated_ms), (10, 20));
    let found = ledger
        .history(&HistoryQuery {
            search: Some("식당 세".into()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].seq, found[0].kind, found[0].ts_ms),
        (2, EventKind::Reply, 20)
    );
    // The tables later versions added work on the upgraded file.
    assert!(ledger.approvals(false).unwrap().is_empty());
    ledger.set_provider_state("alpha", "cursor", "5").unwrap();
    let next = ledger
        .create_task_on("alpha", Transport::Local, "next")
        .unwrap();
    assert_eq!(ledger.task(&next.id).unwrap(), Some(next));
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

#[test]
fn v3_ledger_gains_keys_without_touching_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&format!(
        "{SCHEMA_V1}{SCHEMA_V2}{}{V1_ROWS} PRAGMA user_version=3;",
        inbox::SCHEMA
    ))
    .unwrap();
    insert_task(&conn, "alpha", "맛집 찾아줘").unwrap();
    let rows = |conn: &Connection| -> Vec<String> {
        conn.prepare(&format!(
            "SELECT json_array(rowid, {TASK_COLUMNS}) FROM tasks
             UNION ALL SELECT json_array(seq, task_id, kind, text, ts_ms) FROM events"
        ))
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    };
    let before = rows(&conn);
    drop(conn);

    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(rows(&ledger.lock()), before);
    let unkeyed: i64 = ledger
        .lock()
        .query_row(
            "SELECT count(*) FROM tasks WHERE idempotency_key IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unkeyed, 2);
    let route = (Transport::Local, None);
    let ask = |key| {
        let options = AskOptions {
            idempotency_key: Some(key),
            ..Default::default()
        };
        ledger.submit_once("alpha", route, "맛집 찾아줘", options)
    };
    let first = ask("k").unwrap();
    assert!(!first.existing);
    assert!(ask("k").unwrap().existing);
    // The database itself refuses a second row, whoever writes it.
    let other = ask("other").unwrap().task;
    let duplicate = idempotency::assign(&ledger.lock(), &other.id, "k");
    assert!(matches!(duplicate, Err(Error::Ledger(_))));
    assert_eq!(ledger.task(&first.task.id).unwrap(), Some(first.task));
}

#[test]
fn failed_v4_migration_leaves_a_v3_ledger_that_upgrades_later() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let conn = Connection::open(&path).unwrap();
    // The name is taken, so the migration fails after it added the column.
    conn.execute_batch(&format!(
        "{SCHEMA_V1}{SCHEMA_V2}{} PRAGMA user_version=3;
         CREATE INDEX tasks_idempotency ON tasks(created_ms);",
        inbox::SCHEMA
    ))
    .unwrap();
    let old = insert_task(&conn, "alpha", "before upgrade").unwrap();
    assert!(matches!(Ledger::open(&path), Err(Error::Ledger(_))));
    let (version, columns): (u32, u32) = conn
        .query_row(
            "SELECT (SELECT user_version FROM pragma_user_version),
                (SELECT count(*) FROM pragma_table_info('tasks') WHERE name='idempotency_key')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((version, columns), (3, 0));

    conn.execute_batch("DROP INDEX tasks_idempotency;").unwrap();
    let upgraded = Ledger::open(&path).unwrap();
    assert_eq!(upgraded.task(&old.id).unwrap(), Some(old));
}

/// Every table of a version 4 ledger, with rows in each.
fn v4_ledger(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "{SCHEMA_V1}{SCHEMA_V2}{}{V1_ROWS}{}
         INSERT INTO tasks VALUES ('t-2', 'beta', '예약해 줘', 'awaiting_approval', NULL, NULL, 30, 40, 'key-2');
         INSERT INTO events (task_id, kind, text, ts_ms) VALUES ('t-2', 'submitted', '예약해 줘', 30);
         INSERT INTO approvals VALUES ('p-1', 't-2', 'beta', 'card', 'card', '결제할까?', '[]', 'pending', 40, 40);
         INSERT INTO provider_state VALUES ('beta', 'cursor', '5', 40);
         INSERT INTO routes VALUES ('alpha', 'private', 0, 'suspended', 50);
         INSERT INTO inbox VALUES ('t-2', NULL, 'lease', 3, 1);
         INSERT INTO inbox_receipts VALUES ('t-2', 'r', 'working', 1, 'lease');
         PRAGMA user_version=4;",
        inbox::SCHEMA,
        idempotency::SCHEMA
    ))
    .unwrap();
    conn
}

/// Every row the version 4 tables hold.
fn v4_rows(conn: &Connection) -> Vec<String> {
    conn.prepare(&format!(
        "SELECT json_array(rowid, {TASK_COLUMNS}, idempotency_key) FROM tasks
         UNION ALL SELECT json_array(seq, task_id, kind, text, ts_ms) FROM events
         UNION ALL SELECT json_array(id, task_id, agent, key, kind, question, options, state, created_ms, updated_ms) FROM approvals
         UNION ALL SELECT json_array(agent, key, value, updated_ms) FROM provider_state
         UNION ALL SELECT json_array(agent, transport, enabled, reason, changed_ms) FROM routes
         UNION ALL SELECT json_array(task_id, deadline, lease, max_claims, claims) FROM inbox
         UNION ALL SELECT json_array(task_id, key, state, generation, lease) FROM inbox_receipts"
    ))
    .unwrap()
    .query_map([], |row| row.get(0))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn v4_ledger_gains_rooms_without_touching_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let before = v4_rows(&v4_ledger(&path));
    assert_eq!(before.len(), 10);
    // Opening it again must not apply anything twice.
    for _ in 0..2 {
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(v4_rows(&ledger.lock()), before);
        let (version, roomless): (u32, u32) = ledger
            .lock()
            .query_row(
                "SELECT (SELECT user_version FROM pragma_user_version),
                    (SELECT count(*) FROM tasks WHERE room_id IS NULL)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((version, roomless), (5, 2));
        assert_eq!(ledger.task("t-1").unwrap().unwrap().room, None);
    }
}

#[test]
fn failed_v5_migration_leaves_a_v4_ledger_that_upgrades_later() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let conn = v4_ledger(&path);
    let before = v4_rows(&conn);
    // The name is taken, so the migration fails at its last statement.
    conn.execute_batch("CREATE INDEX tasks_by_room ON tasks(created_ms);")
        .unwrap();
    assert!(matches!(Ledger::open(&path), Err(Error::Ledger(_))));
    let (version, tables, columns): (u32, u32, u32) = conn
        .query_row(
            "SELECT (SELECT user_version FROM pragma_user_version),
                (SELECT count(*) FROM sqlite_master WHERE name IN ('rooms','room_agents')),
                (SELECT count(*) FROM pragma_table_info('tasks') WHERE name='room_id')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((version, tables, columns), (4, 0, 0));

    conn.execute_batch("DROP INDEX tasks_by_room;").unwrap();
    let upgraded = Ledger::open(&path).unwrap();
    assert_eq!(v4_rows(&upgraded.lock()), before);
}
