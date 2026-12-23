use super::*;
use crate::dots::rotate::remaining_grants;

const PYTHON: &str = "NUNCHI_DOTS_BRIDGE_PYTHON";

#[test]
fn revoke_empties_grants_and_subscriptions_in_the_pinned_bridge() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let mut s = settings(home.path());
    s.python = python.into();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let revoke = || {
        let status = launcher(&s, &keys, Action::Revoke)
            .unwrap()
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    };
    // The first run creates the bridge schema.
    revoke();
    let database = s.directory.join("data/bridge.sqlite3");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "INSERT INTO oauth_pending VALUES ('p', '{}', NULL, 9e12);
         INSERT INTO oauth_codes VALUES ('c', '{}', 9e12);
         INSERT INTO oauth_grants VALUES ('g', 'dots-bridge', 'events:read', 'r', 'owner',
             'a', 'f', 9000000000000, 9000000000000);
         INSERT INTO subscriptions VALUES ('s', 'owner', 'default', x'00', 9e12, 0);",
    )
    .unwrap();
    drop(db);
    assert_eq!(remaining_grants(&database).unwrap(), 4);
    revoke();
    assert_eq!(remaining_grants(&database).unwrap(), 0);
}
