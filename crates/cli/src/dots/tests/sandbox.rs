use super::*;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

#[test]
fn data_is_private_before_exec_and_never_follows_a_link() {
    let home = tempfile::tempdir().unwrap();
    let mut s = settings(home.path());
    s.python = "/usr/bin/true".into();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let data = s.directory.join("data");
    let launch = || launcher(&s, &keys, Action::Serve(home.path()));
    launch().unwrap();
    assert_eq!(data.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    launcher(&s, &keys, Action::Revoke(home.path())).unwrap();
    assert_eq!(data.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let other = s.directory.join("other");
    std::fs::rename(&data, &other).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&other, &data).unwrap();
    assert!(launch().is_err());
    assert_eq!(
        other.metadata().unwrap().permissions().mode() & 0o777,
        0o755
    );
}

pub(super) fn install_venv(s: &Settings, python: &Path) {
    let installed = python.parent().unwrap().parent().unwrap();
    let venv = s.directory.join("venv");
    std::fs::create_dir_all(venv.join("bin")).unwrap();
    symlink(python, &s.python).unwrap();
    for name in ["pyvenv.cfg", "lib"] {
        symlink(installed.join(name), venv.join(name)).unwrap();
    }
}

#[test]
fn serve_and_revoke_can_write_only_bridge_state_and_run_only_python() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let s = settings(home.path());
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    std::fs::write(home.path().join("ledger.db"), "test").unwrap();
    let _listener = UnixListener::bind(nunchi_core::socket_path(home.path())).unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(outside.path(), "readable").unwrap();
    // Exercise the normal in-home venv layout without modifying the pinned installation.
    install_venv(&s, Path::new(&python));
    for name in ["venv.new", "venv.old"] {
        std::fs::create_dir(s.directory.join(name)).unwrap();
    }
    for file in [
        "bridge.toml",
        "serve.py",
        "venv/installed",
        "venv.new/installed",
        "venv.old/installed",
        "unknown",
    ] {
        std::fs::write(s.directory.join(file), "test").unwrap();
    }
    crate::launchd::Log::open(&job().log_path(home.path())).unwrap();
    // Ask the kernel about lookup permission, without contacting a Keychain service.
    std::fs::write(
        s.directory.join("check.py"),
        r#"
import ctypes, errno, fcntl, os, socket, ssl, subprocess, sys, shutil, sqlite3
from pathlib import Path
bridge = Path.home()
data = bridge / "data"
home = bridge.parent
ledger = home / "ledger.db"
def denied(action):
    try:
        action()
    except PermissionError:
        return
    raise AssertionError("operation was permitted")
denied(lambda: (bridge / "venv.new/installed").write_text("changed"))
for path in ["venv.old/installed", "unknown", "new-file", "bridge.lock"]:
    denied(lambda: (bridge / path).write_text("changed"))
denied(lambda: (bridge / "new-folder").mkdir())
denied(lambda: data.rename(bridge / "moved-data"))
denied(lambda: data.chmod(0o755))
if sys.argv[3] != "revoke":
    assert os.path.samestat(os.fstat(0), (bridge / "bridge.lock").stat())
    fcntl.flock(0, fcntl.LOCK_EX | fcntl.LOCK_NB)
    try:
        os.write(0, b"x")
    except OSError as error:
        assert error.errno == errno.EBADF
    else:
        raise AssertionError("writable inherited lock")
denied(ledger.read_bytes)
denied(lambda: ledger.write_bytes(b"changed"))
outside = Path(sys.argv[1])
assert outside.read_text() == "readable"
denied(lambda: outside.write_text("changed"))
daemon = home / "nunchi.sock"
def connect(path):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(str(path))
for original in [ledger, daemon]:
    alias = data / (original.name + ".sym")
    alias.symlink_to(original)
    if original == ledger:
        denied(alias.read_bytes)
        denied(lambda: alias.write_text("changed"))
    else:
        denied(lambda: connect(alias))
    alias.unlink()
    denied(lambda: original.rename(data / original.name))
for original in [ledger, daemon, outside, bridge / "serve.py", bridge / "venv/installed"]:
    alias = data / "hard"
    def use_link():
        alias.hardlink_to(original)
        if original == daemon:
            connect(alias)
        else:
            alias.write_text("changed")
    denied(use_link)
    alias.unlink(missing_ok=True)
replacement = data / "replacement"
replacement.write_text("test")
denied(lambda: replacement.replace(bridge / "serve.py"))
denied(lambda: (bridge / "venv").rename(bridge / "other-venv"))
denied(lambda: bridge.rename(home / "moved"))
for path in ["venv/installed", "venv/new", "serve.py", "bridge.toml"]:
    denied(lambda: (bridge / path).write_text("changed"))
denied(lambda: (bridge / "venv/bin/python").unlink())
denied(lambda: subprocess.run(["/usr/bin/security", "help"], check=True))
denied(lambda: subprocess.run(["/bin/launchctl", "help"], check=True))
denied(lambda: subprocess.run(["/bin/sh", "-c", "exit 0"], check=True))
copy = shutil.copy("/usr/bin/true", data / "copy")
denied(lambda: subprocess.run([copy], check=True))
subprocess.run([sys.executable, "-IB", "-c", "pass"], check=True)
with socket.socket(socket.AF_UNIX) as sock:
    denied(lambda: sock.connect(str(home / "nunchi.sock")))
check = ctypes.CDLL("/usr/lib/libsandbox.dylib").sandbox_check
check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
def lookup(name):
    return check(os.getpid(), b"mach-lookup", 2, name)
assert lookup(b"com.example.allowed") == 0
for name in (b"com.apple.SecurityServer", b"com.apple.securityd", b"com.apple.securityd.xpc",
             b"com.apple.coreservices.launchservicesd", b"com.apple.lsd.open",
             b"com.apple.coreservices.appleevents", b"com.apple.appleeventsd",
             b"com.apple.launchd", b"com.apple.xpc.launchd"):
    assert lookup(name) == 1, name
for op in (b"job-creation", b"lsopen", b"appleevent-send"):
    assert check(os.getpid(), op, 0) == 1, op
assert (bridge / "bridge.toml").read_bytes()
with sqlite3.connect(data / "test.db") as db:
    db.execute("PRAGMA journal_mode=DELETE")
    db.execute("CREATE TABLE IF NOT EXISTS probe (id INTEGER)")
    db.execute("INSERT INTO probe VALUES (1)")
    assert (data / "test.db-journal").exists()
    db.commit()
    assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
    db.execute("INSERT INTO probe VALUES (2)")
    assert all((data / name).exists() for name in ["test.db-wal","test.db-shm"])
with socket.socket(socket.AF_UNIX) as sock:
    denied(lambda: sock.bind(str(bridge / "test.sock")))
    path = bridge / "bridge.sock"
    if sys.argv[3] == "revoke":
        denied(lambda: sock.bind(str(path)))
    else:
        with socket.socket(socket.AF_UNIX) as stale:
            stale.bind(str(path))
        path.unlink()
        sock.bind(str(path))
        path.chmod(0o600)
        path.unlink()
for suffix in ["", ".1"]:
    log = Path(sys.argv[2] + suffix)
    if sys.argv[3] == "launchd":
        log.write_text("test")
    else:
        denied(lambda: log.write_text("test"))
assert sys.dont_write_bytecode
ssl.create_default_context()
from dots_bridge.webhooks import httpx, DELIVERY_TIMEOUT
client = httpx.AsyncClient(timeout=DELIVERY_TIMEOUT, follow_redirects=False, trust_env=False)
import anyio
anyio.run(client.aclose)
"#,
    )
    .unwrap();
    for action in [
        Action::Serve(home.path()),
        Action::Revoke(home.path()),
        Action::Launchd(home.path()),
    ] {
        let mut command = launcher::isolated_command(&s, &keys, &action).unwrap();
        let mode = match action {
            Action::Serve(_) => "serve",
            Action::Launchd(_) => "launchd",
            Action::Revoke(_) => "revoke",
        };
        if !matches!(action, Action::Revoke(_)) {
            command.stdin(rotate::bridge_lock(&s, "busy").unwrap());
        }
        let result = command
            .args(["-I", "-B"])
            .arg(s.directory.join("check.py"))
            .arg(outside.path())
            .arg(job().log_path(home.path()))
            .arg(mode)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn python_inside_home_outside_bridge_is_refused_before_launch() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let path = home.path().join("other-python");
    symlink("/usr/bin/true", &path).unwrap();
    let config = Config::parse(&format!("{CONFIG}\nbridge_python='{}'", path.display())).unwrap();
    let err = ready_port(AGENT, &config, home.path()).unwrap_err();
    assert!(err.to_string().contains("dots/venv"), "{err}");
}

#[test]
fn python_in_writable_bridge_directory_is_refused() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let dir = home.path().join("dots");
    std::fs::create_dir(&dir).unwrap();
    let python = dir.join("python");
    symlink("/usr/bin/true", &python).unwrap();
    let config = Config::parse(&format!("{CONFIG}\nbridge_python='{}'", python.display())).unwrap();
    let err = ready_port(AGENT, &config, home.path()).unwrap_err();
    assert!(err.to_string().contains("venv"), "{err}");
}
