use super::*;
use crate::dots::rotate::remaining_grants;
use std::io::BufReader;

#[test]
fn revoke_owns_the_lock_across_exec_until_python_exits() {
    if let Some((home, _)) = launchd::chosen() {
        let python = launchd::script(
            "import os, sys\nprint(f'revoking={os.getpid()}', flush=True)\nsys.stdin.read()\nsys.exit(17)",
        );
        let config = format!("{CONFIG}\nbridge_python='{}'", python.display());
        std::fs::write(home.join("config.toml"), config).unwrap();
        dispatch(Command::Revoke, &home, Arc::new(MemoryStore::default())).unwrap();
        panic!("revoke did not exec");
    }
    let home = tempfile::tempdir().unwrap();
    let mut child = launchd::child(home.path(), "revoke");
    let mut out = BufReader::new(child.stdout.take().unwrap());
    assert_eq!(
        launchd::printed(&mut out, "revoking="),
        child.id().to_string()
    );
    // Use the child's valid runtime, but never reach the keys or replace the test runner.
    let s = settings(home.path());
    let err = dispatch(
        Command::Serve { launchd: false },
        home.path(),
        Arc::new(crate::testing::Untouchable),
    )
    .unwrap_err();
    assert!(err.to_string().contains("revoke is in progress"), "{err}");
    assert_eq!(child.wait().unwrap().code(), Some(17));
    let _released = rotate::bridge_lock(&s, "still locked after exit").unwrap();
}

#[test]
fn revoke_refuses_a_busy_bridge_before_inspecting_the_database() {
    if crate::testing::rerun_alone() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let s = settings(home);
    crate::dots::versions::test_python(home);
    prepare(home, &s).unwrap();
    std::fs::write(home.join("config.toml"), CONFIG).unwrap();
    let data = s.directory.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("bridge.sqlite3"), b"invalid database".repeat(256)).unwrap();
    let revoke = || {
        dispatch(Command::Revoke, home, Arc::new(MemoryStore::default()))
            .unwrap_err()
            .to_string()
    };
    let held = rotate::bridge_lock(&s, "busy").unwrap();
    let refused = revoke();
    assert!(
        refused.starts_with("nunchi dots serve") && refused.contains("close Funnel"),
        "{refused}"
    );
    drop(held);
    assert!(revoke().contains("is damaged"));
}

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
        let status = launcher(&s, &keys, Action::Revoke(home.path()))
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
