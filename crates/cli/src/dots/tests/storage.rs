use super::*;

#[test]
fn protected_store_run_preserves_transactions_and_errors_without_recreating_files() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the pinned Python");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let mut s = settings(home.path());
    s.python = python.into();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let result = launcher::isolated_command(&s, &keys, &Action::Serve(home.path()))
        .unwrap()
        .args(["-IB", "src/dots/tests/store.py"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn serve_never_opens_an_existing_database_outside_sqlite() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the pinned Python");
        return;
    };
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let mut s = settings(home.path());
    s.python = python.into();
    s.port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let lock = rotate::bridge_lock(&s, "busy").unwrap();
    launchd::script(
        r#"
import os, runpy, sys, uvicorn
def check(server, **kwargs):
    store = server.config.app.state.bridge.store
    store._execute(lambda db: db.execute("CREATE TABLE sample(x)"))
    assert store.path.stat().st_mode & 0o777 == 0o600
    def watch(event, args):
        if event == "open" and args[0] == os.fspath(store.path):
            raise AssertionError("non-SQLite open on existing database")
    sys.addaudithook(watch)
    assert store._execute(lambda db: db.execute("SELECT count(*) FROM sample").fetchone()[0]) == 0
    assert store._execute(lambda db: db.execute("PRAGMA busy_timeout").fetchone()[0]) == 10000
    print("checked")
uvicorn.Server.run = check
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name="__main__")
"#,
    );
    let result = launcher(&s, &keys, Action::Serve(home.path()))
        .unwrap()
        .args(["--lock", "0"])
        .stdin(lock)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"checked\n");
}

#[test]
fn serve_refuses_changed_store_before_listening() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the pinned Python");
        return;
    };
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let mut s = settings(home.path());
    s.python = python.into();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let lock = rotate::bridge_lock(&s, "busy").unwrap();
    launchd::script(
        r#"
import runpy, sys, uvicorn
from dots_bridge.store import Store
Store._execute = Store.run
uvicorn.Server.run = lambda *args, **kwargs: sys.exit("unexpected start")
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name="__main__")
"#,
    );
    let result = launcher(&s, &keys, Action::Serve(home.path()))
        .unwrap()
        .args(["--lock", "0"])
        .stdin(lock)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("unexpected dots-bridge Store._execute"),
        "{error}"
    );
}
