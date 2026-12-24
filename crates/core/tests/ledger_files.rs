use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use nunchi_core::Error;
use nunchi_core::ledger::Ledger;

/// The main file, then the two SQLite keeps next to it while a connection is open.
fn files(home: &Path) -> [PathBuf; 3] {
    ["ledger.db", "ledger.db-wal", "ledger.db-shm"].map(|name| home.join(name))
}

fn modes(home: &Path) -> [u32; 3] {
    files(home).map(|path| path.metadata().unwrap().permissions().mode() & 0o777)
}

#[test]
fn fresh_and_reopened_ledgers_are_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = nunchi_core::ledger_path(dir.path());
    for prompt in ["first", "second"] {
        let ledger = Ledger::open(&path).unwrap();
        ledger.create_task("echo", prompt).unwrap();
        assert_eq!(modes(dir.path()), [0o600; 3], "{prompt}");
    }
}

#[test]
fn existing_readable_ledger_is_tightened_with_its_wal_and_shm() {
    let dir = tempfile::tempdir().unwrap();
    let path = nunchi_core::ledger_path(dir.path());
    // A connection that stays open keeps the -wal and -shm files in place.
    let earlier = Ledger::open(&path).unwrap();
    let task = earlier.create_task("echo", "before").unwrap();
    for file in files(dir.path()) {
        fs::set_permissions(file, Permissions::from_mode(0o644)).unwrap();
    }
    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(modes(dir.path()), [0o600; 3]);
    assert_eq!(ledger.task(&task.id).unwrap(), Some(task));
}

#[test]
fn symlinked_ledger_file_is_refused_and_its_target_keeps_its_mode() {
    for index in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("unrelated");
        fs::write(&target, "").unwrap();
        fs::set_permissions(&target, Permissions::from_mode(0o644)).unwrap();
        let link = &files(dir.path())[index];
        symlink(&target, link).unwrap();
        let opened = Ledger::open(&nunchi_core::ledger_path(dir.path()));
        assert!(matches!(opened, Err(Error::Io(_))), "{link:?}");
        let mode = target.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "{link:?}");
    }
}
