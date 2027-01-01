use super::*;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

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
    for file in ["bridge.toml", "serve.py", "venv/installed"] {
        std::fs::write(s.directory.join(file), "test").unwrap();
    }
    crate::launchd::Log::open(&job().log_path(home.path())).unwrap();
    // Ask the kernel about lookup permission, without contacting a Keychain service.
    std::fs::write(
        s.directory.join("check.py"),
        r#"
import ctypes, os, socket, ssl, subprocess, sys, shutil, sqlite3
from pathlib import Path
bridge = Path.home()
home = bridge.parent
ledger = home / "ledger.db"
def denied(action):
    try:
        action()
    except PermissionError:
        return
    raise AssertionError("operation was permitted")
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
    alias = bridge / (original.name + ".sym")
    alias.symlink_to(original)
    if original == ledger:
        denied(alias.read_bytes)
        denied(lambda: alias.write_text("changed"))
    else:
        denied(lambda: connect(alias))
    alias.unlink()
    denied(lambda: original.rename(bridge / original.name))
for original in [ledger, daemon, outside, bridge / "serve.py", bridge / "venv/installed"]:
    alias = bridge / "hard"
    def use_link():
        alias.hardlink_to(original)
        if original == daemon:
            connect(alias)
        else:
            alias.write_text("changed")
    denied(use_link)
    alias.unlink(missing_ok=True)
replacement = bridge / "replacement"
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
copy = shutil.copy("/usr/bin/true", bridge / "copy")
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
with sqlite3.connect(bridge / "test.db") as db:
    db.execute("CREATE TABLE IF NOT EXISTS probe (id INTEGER)")
    db.execute("INSERT INTO probe VALUES (1)")
with socket.socket(socket.AF_UNIX) as sock:
    path = bridge / "test.sock"
    sock.bind(str(path))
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
        let result = launcher::isolated_command(&s, &keys, &action)
            .unwrap()
            .args(["-I", "-B"])
            .arg(s.directory.join("check.py"))
            .arg(outside.path())
            .arg(job().log_path(home.path()))
            .arg(if matches!(action, Action::Launchd(_)) {
                "launchd"
            } else {
                "other"
            })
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
