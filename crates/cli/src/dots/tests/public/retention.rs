use super::*;
use rusqlite::Connection;

fn seed(home: &Path, s: &Settings, keys: &Keys) {
    // Let the pinned bridge initialize the schema and its storage key check.
    assert!(
        launcher(s, keys, Action::Revoke(home))
            .unwrap()
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    let db = Connection::open(s.directory.join("data/bridge.sqlite3")).unwrap();
    db.execute_batch(
        "INSERT INTO oauth_pending VALUES ('login', '{}', NULL, 9e12);
         INSERT INTO subscriptions VALUES ('s','owner','default',x'00',9e12,0);
         INSERT INTO messages(request_id,event_id,subscription_id,channel,text,metadata,
           created_at,expires_at,delivery_status,next_attempt_at,fingerprint,event)
         SELECT id,id,'s','default','test','{}',0,unixepoch()-days*86400,status,9e12,'f','{}'
         FROM (SELECT 'old' id, 31 days, 'accepted' status
               UNION ALL SELECT 'recent',29,'accepted'
               UNION ALL SELECT 'waiting',-1,'accepted'
               UNION ALL SELECT 'queued',-1,'queued');",
    )
    .unwrap();
}

#[tokio::test]
async fn startup_prunes_only_expired_terminal_messages_after_thirty_days() {
    let Some(mut bridge) = Bridge::start_with(seed).await else {
        return;
    };
    // Uvicorn sets Date on tick zero, then awaits prune before acting on SIGTERM.
    // Wait for that tick, not just a listening socket, and reap before opening SQLite.
    let response = client()
        .build()
        .unwrap()
        .get(bridge.url("/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers().contains_key("date"));
    bridge.stop();
    let db = Connection::open(bridge.home.path().join("dots/data/bridge.sqlite3")).unwrap();
    let rows: String = db.query_row(
        "SELECT group_concat(request_id) FROM (SELECT request_id FROM messages ORDER BY request_id)",
        [], |r| r.get(0)).unwrap();
    assert_eq!(rows, "queued,recent,waiting");
    let logins: i64 = db
        .query_row("SELECT count(*) FROM oauth_pending", [], |r| r.get(0))
        .unwrap();
    assert_eq!(logins, 1);
}
