use super::*;
use crate::dots::prepare;
use crate::dots::tests::settings;
use nunchi_providers::dots::Keys;
use nunchi_providers::keychain::{MemoryStore, account_home};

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

#[test]
fn refuses_while_serve_holds_the_bridge_lock() {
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
fn deletes_only_the_scoped_account_and_reports_a_missing_item() {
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
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let database = home.database();
    for file in database_files(&database) {
        std::fs::write(&file, "").unwrap();
        assert!(home.rotate(&store, KeyKind::Storage).is_err());
        assert!(home.stored(&store, "storage"));
        std::fs::remove_file(&file).unwrap();
    }
    home.rotate(&store, KeyKind::Storage).unwrap();
}

#[test]
fn owner_key_stays_until_revoke_emptied_the_database() {
    let store = MemoryStore::default();
    let home = Home::new(&store);
    let db = Connection::open(home.database()).unwrap();
    db.execute_batch(
        "CREATE TABLE subscriptions (id TEXT PRIMARY KEY);
         INSERT INTO subscriptions VALUES ('s-1');",
    )
    .unwrap();
    assert!(home.rotate(&store, KeyKind::Owner).is_err());
    assert!(home.stored(&store, "owner"));
    db.execute("DELETE FROM subscriptions", []).unwrap();
    home.rotate(&store, KeyKind::Owner).unwrap();
}
