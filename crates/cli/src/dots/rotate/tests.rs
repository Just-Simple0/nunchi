use super::*;
use crate::dots::prepare;
use crate::dots::tests::settings;
use nunchi_providers::dots::Keys;
use nunchi_providers::keychain::{MemoryStore, StoreError, account_home};
use std::sync::Arc;

struct Home {
    dir: tempfile::TempDir,
    settings: Settings,
}

impl Home {
    fn new(store: &MemoryStore) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings(dir.path());
        prepare(dir.path(), &settings).unwrap();
        Keys::load_or_create(store, dir.path(), &settings).unwrap();
        Self { dir, settings }
    }

    fn rotate(&self, store: &MemoryStore, kind: KeyKind) -> anyhow::Result<String> {
        rotate_key(store, self.dir.path(), &self.settings, kind).map(|(account, _)| account)
    }

    fn stored(&self, store: &MemoryStore, name: &str) -> bool {
        let (_, suffix) = account_home(self.dir.path()).unwrap();
        store
            .get(&format!("dots-{name}-key{suffix}"))
            .unwrap()
            .is_some()
    }

    fn database(&self) -> PathBuf {
        let data = self.settings.directory.join("data");
        std::fs::create_dir_all(&data).unwrap();
        data.join("bridge.sqlite3")
    }
}

/// Re-runs the calling test alone in a child and returns true in the parent.
/// macOS posix_spawn copies every descriptor, close-on-exec ones included, into the new child
/// until it execs, so a sibling test spawning a process can keep a just-dropped bridge.lock
/// description locked and fail the next try_lock. The child runs no other test and spawns nothing.
fn rerun_alone() -> bool {
    const SENTINEL: &str = "NUNCHI_DOTS_ROTATE_CHILD";
    if std::env::var_os(SENTINEL).is_some() {
        return false;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .env(SENTINEL, "1")
        .args(["--exact", std::thread::current().name().unwrap()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains(" 1 passed"),
        "{stdout}"
    );
    true
}

#[test]
fn refuses_while_serve_holds_the_bridge_lock() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let held = File::create(home.settings.directory.join("bridge.lock")).unwrap();
    held.try_lock().unwrap();
    for kind in [KeyKind::Owner, KeyKind::Api, KeyKind::Storage] {
        assert!(home.rotate(&store, kind).is_err());
    }
    for name in ["owner", "api", "storage"] {
        assert!(home.stored(&store, name));
    }
    drop(held);
    home.rotate(&store, KeyKind::Api).unwrap();
}

#[test]
fn symlinked_bridge_lock_is_refused_before_any_key_is_touched() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let target = home.dir.path().join("elsewhere");
    File::create(&target).unwrap();
    std::os::unix::fs::symlink(&target, home.settings.directory.join("bridge.lock")).unwrap();
    for kind in [KeyKind::Owner, KeyKind::Api, KeyKind::Storage] {
        assert!(home.rotate(&store, kind).is_err());
    }
    for name in ["owner", "api", "storage"] {
        assert!(home.stored(&store, name));
    }
    let empty = MemoryStore::default();
    assert!(crate::dots::serve(home.dir.path(), &home.settings, &empty, None).is_err());
    // Reading the keys would have created them.
    for name in ["owner", "api", "storage"] {
        assert!(!home.stored(&empty, name));
    }
}

/// A Keychain that must not be used.
struct Untouchable;

impl SecretStore for Untouchable {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        panic!("read {account}");
    }
    fn create(&self, account: &str, _: &str) -> Result<(), StoreError> {
        panic!("created {account}");
    }
    fn set(&self, account: &str, _: &str) -> Result<(), StoreError> {
        panic!("replaced {account}");
    }
    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        panic!("deleted {account}");
    }
}

#[test]
fn damaged_database_stops_owner_rotation_and_revoke_with_the_way_out() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    std::fs::write(
        home.dir.path().join("config.toml"),
        crate::dots::tests::CONFIG,
    )
    .unwrap();
    let database = home.database();
    let revoke = |store: Arc<dyn SecretStore>| {
        // There is no python, so a revoke that goes on fails to start it.
        let err = crate::dots::dispatch(crate::dots::Command::Revoke, home.dir.path(), store);
        format!("{:#}", err.unwrap_err())
    };
    for damage_header in [true, false] {
        let db = Connection::open(&database).unwrap();
        for table in REVOKED_TABLES {
            db.execute(&format!("CREATE TABLE {table} (id TEXT)"), [])
                .unwrap();
        }
        drop(db);
        let usable = revoke(Arc::new(MemoryStore::default()));
        assert!(usable.contains("starting dots-bridge"), "{usable}");
        let mut bytes = std::fs::read(&database).unwrap();
        // The schema is on the first page, the tables on the others.
        let damaged = if damage_header {
            0..100
        } else {
            4096..bytes.len()
        };
        bytes[damaged].fill(0xff);
        std::fs::write(&database, bytes).unwrap();
        let rotate = format!("{:#}", home.rotate(&store, KeyKind::Owner).unwrap_err());
        for refused in [rotate, revoke(Arc::new(Untouchable))] {
            assert!(refused.contains("is damaged"), "{refused}");
            // Uninstalling frees the port, so the Funnel comes first.
            let funnel = refused.find("tailscale funnel reset").unwrap();
            let stop = refused.find("nunchi service uninstall");
            assert!(stop.is_some_and(|stop| funnel < stop), "{refused}");
            assert!(refused.contains("-wal/-shm/-journal"), "{refused}");
        }
        assert!(home.stored(&store, "owner"));
        std::fs::rename(&database, home.dir.path().join("moved")).unwrap();
    }
    home.rotate(&store, KeyKind::Owner).unwrap();
}

#[test]
fn deletes_only_the_scoped_account_and_reports_a_missing_item() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let other = Home::new(&store);
    let (_, suffix) = account_home(home.dir.path()).unwrap();
    assert_eq!(
        home.rotate(&store, KeyKind::Api).unwrap(),
        format!("dots-api-key{suffix}")
    );
    assert!(!home.stored(&store, "api"));
    assert!(home.stored(&store, "owner") && home.stored(&store, "storage"));
    for name in ["owner", "api", "storage"] {
        assert!(other.stored(&store, name));
    }
    let missing = home.rotate(&store, KeyKind::Api).unwrap_err();
    assert!(matches!(
        missing.downcast_ref(),
        Some(nunchi_providers::dots::KeyError::NotFound(_))
    ));
}

#[test]
fn storage_key_stays_while_any_database_file_exists() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let data = home.settings.directory.join("data");
    std::fs::create_dir_all(&data).unwrap();
    for name in [
        "bridge.sqlite3",
        "bridge.sqlite3-wal",
        "bridge.sqlite3-shm",
        "bridge.sqlite3-journal",
    ] {
        let file = data.join(name);
        std::fs::write(&file, "").unwrap();
        assert!(home.rotate(&store, KeyKind::Storage).is_err(), "{name}");
        assert!(home.stored(&store, "storage"), "{name}");
        std::fs::remove_file(&file).unwrap();
    }
    home.rotate(&store, KeyKind::Storage).unwrap();
}

#[test]
fn owner_key_stays_while_the_database_lacks_some_bridge_tables() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let db = Connection::open(home.database()).unwrap();
    // Leaves only SQLite's own sqlite_sequence.
    db.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT); DROP TABLE t;")
        .unwrap();
    home.rotate(&store, KeyKind::Owner).unwrap();
    Keys::load_or_create(&store, home.dir.path(), &home.settings).unwrap();
    for (table, missing) in [
        (
            "messages",
            "oauth_pending, oauth_codes, oauth_grants, subscriptions",
        ),
        ("oauth_pending", "oauth_codes, oauth_grants, subscriptions"),
        ("oauth_codes", "oauth_grants, subscriptions"),
        ("subscriptions", "no oauth_grants table"),
    ] {
        db.execute(&format!("CREATE TABLE {table} (id TEXT)"), [])
            .unwrap();
        let refused = home.rotate(&store, KeyKind::Owner).unwrap_err().to_string();
        assert!(refused.contains(missing), "{refused}");
        assert!(home.stored(&store, "owner"), "{table}");
    }
    db.execute("CREATE TABLE oauth_grants (id TEXT)", [])
        .unwrap();
    home.rotate(&store, KeyKind::Owner).unwrap();
}

#[test]
fn owner_key_stays_until_revoke_emptied_the_database() {
    if rerun_alone() {
        return;
    }
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let db = Connection::open(home.database()).unwrap();
    db.execute_batch(
        "CREATE TABLE oauth_pending (id TEXT PRIMARY KEY);
         CREATE TABLE oauth_codes (id TEXT PRIMARY KEY);
         CREATE TABLE oauth_grants (id TEXT PRIMARY KEY);
         CREATE TABLE subscriptions (id TEXT PRIMARY KEY);",
    )
    .unwrap();
    for table in [
        "oauth_pending",
        "oauth_codes",
        "oauth_grants",
        "subscriptions",
    ] {
        db.execute(&format!("INSERT INTO {table} VALUES ('row-1')"), [])
            .unwrap();
        assert!(home.rotate(&store, KeyKind::Owner).is_err(), "{table}");
        assert!(home.stored(&store, "owner"), "{table}");
        db.execute(&format!("DELETE FROM {table}"), []).unwrap();
    }
    home.rotate(&store, KeyKind::Owner).unwrap();
}
