//! `serve`, mostly with a socket like the one launchd hands over. It replaces its process, so each
//! test re-runs itself in a child that becomes the bridge.

use super::*;
use crate::dots::rotate::{bridge_lock, rotate_key};
use nunchi_providers::dots::{KeyError, KeyKind};
use nunchi_providers::keychain::StoreError;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::process::{Child, ChildStdout, Stdio};
use std::time::Duration;

const HOME: &str = "NUNCHI_DOTS_LAUNCHD_HOME";
const CASE: &str = "NUNCHI_DOTS_LAUNCHD_CASE";

/// Starts the calling test in a child with `case`.
pub(super) fn child(home: &Path, case: &str) -> Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .env(HOME, home)
        .env(CASE, case)
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The home and case the parent chose, when this process is the child.
pub(super) fn chosen() -> Option<(PathBuf, String)> {
    Some((std::env::var_os(HOME)?.into(), std::env::var(CASE).unwrap()))
}

/// Serves on `socket`, or as in a terminal without one, configured for `port`.
/// Returns only if the bridge could not be started.
fn become_bridge(home: &Path, python: PathBuf, socket: Option<TcpListener>, port: u16) {
    let log = job().log_path(home);
    // As `nunchi` does first; the bridge continues the same file.
    crate::launchd::Log::open(&log).unwrap();
    let mut settings = settings(home);
    settings.python = python;
    settings.port = port;
    let store = Spawning {
        inner: MemoryStore::default(),
        home: home.to_owned(),
        socket: socket.as_ref().map(AsRawFd::as_raw_fd),
    };
    panic!("{:?}", serve(home, &settings, &store, socket).unwrap_err());
}

/// Starts a process for each access, as the real Keychain does with `security`, right after
/// someone tries to rotate a key.
struct Spawning {
    inner: MemoryStore,
    home: PathBuf,
    socket: Option<i32>,
}

impl Spawning {
    fn spawn(&self) {
        let settings = settings(&self.home);
        let refused = rotate_key(&self.inner, &self.home, &settings, KeyKind::Api).unwrap_err();
        // A KeyError would mean that the rotation got past the lock.
        assert!(refused.downcast_ref::<KeyError>().is_none(), "{refused}");
        // /dev/fd/N reports another device number than the file, so ask stat about its stdin.
        let output = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "for fd in /dev/fd/*; do stat -f %d:%i <&\"${fd##*/}\"; done 2>/dev/null\n\
                 [ ! -S \"/dev/fd/$1\" ] && echo 'no socket'",
                "sh",
                &self.socket.map(|fd| fd.to_string()).unwrap_or_default(),
            ])
            .output()
            .unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("no socket"), "a child inherited the socket");
        let lock = settings.directory.join("bridge.lock");
        let lock = lock.metadata().unwrap();
        let lock = format!("{}:{}", lock.dev(), lock.ino());
        assert!(
            output.lines().all(|file| file != lock),
            "a child inherited the lock"
        );
    }
}

impl SecretStore for Spawning {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        self.spawn();
        self.inner.get(account)
    }
    fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.spawn();
        self.inner.create(account, value)
    }
    fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.set(account, value)
    }
    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        self.inner.delete(account)
    }
}

fn loopback() -> (TcpListener, u16) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}

/// The value the child printed after `name`.
pub(super) fn printed(out: &mut BufReader<ChildStdout>, name: &str) -> String {
    let mut line = String::new();
    while out.read_line(&mut line).unwrap() > 0 {
        if let Some((_, value)) = line.trim_end().split_once(name) {
            return value.to_owned();
        }
        line.clear();
    }
    panic!("the child did not print {name}");
}

fn log(home: &Path) -> String {
    let path = job().log_path(home);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    std::fs::read_to_string(path).unwrap()
}

thread_local! {
    static SCRIPT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Change only the Python entry point, never the executable or sandbox policy.
pub(in crate::dots) fn use_stand_in(command: &mut std::process::Command) {
    if let Some(source) = SCRIPT.take() {
        command.args(["-c", source]);
    }
}

pub(super) fn script(body: &'static str) -> PathBuf {
    SCRIPT.set(Some(body));
    if let Some(python) = std::env::var_os(PYTHON) {
        return python.into();
    }
    // These two descriptor tests need only the developer tools' standard library.
    crate::dots::versions::test_python(&chosen().unwrap().0)
}

fn stand_in(home: &Path, module: &str, source: &str) -> PathBuf {
    let dir = home.join("dots/stand-in");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(module).with_extension("py"), source).unwrap();
    script(
        r#"import os, runpy, sys
sys.path.insert(0, os.path.join(os.environ["HOME"], "stand-in"))
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name="__main__")
"#,
    )
}

#[test]
fn only_the_bridge_inherits_the_lock_and_the_socket() {
    if let Some((home, case)) = chosen() {
        let (socket, port) = loopback();
        let socket = (case == "launchd").then_some(socket);
        let python = script(
            r#"import os, stat, sys
lock = os.fstat(int(sys.argv[sys.argv.index("--lock")+1]))
print(f"lock={lock.st_dev}:{lock.st_ino}")
if "--launchd" in sys.argv:
    assert stat.S_ISSOCK(os.fstat(int(sys.argv[sys.argv.index("--launchd")+1])).st_mode)
    print("socket=yes")
print(f"pid={os.getpid()}", flush=True)
sys.stdin.read()
"#,
        );
        return become_bridge(&home, python, socket, port);
    }
    for case in ["launchd", "terminal"] {
        let home = tempfile::tempdir().unwrap();
        let mut child = child(home.path(), case);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let inherited = printed(&mut out, "lock=");
        let lock = std::fs::File::open(home.path().join("dots/bridge.lock")).unwrap();
        let file = lock.metadata().unwrap();
        assert_eq!(inherited, format!("{}:{}", file.dev(), file.ino()));
        if case == "launchd" {
            assert_eq!(printed(&mut out, "socket="), "yes");
        }
        // launchd tracks the pid it started.
        assert_eq!(printed(&mut out, "pid="), child.id().to_string());
        assert!(matches!(
            lock.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        assert!(child.wait().unwrap().success());
        let run = Instance::read(&job(), home.path()).unwrap();
        assert_eq!(
            run.map(|run| u32::try_from(run.pid).unwrap()),
            (case == "launchd").then_some(child.id())
        );
    }
}

#[test]
fn serve_restarted_during_a_rotation_waits_for_the_new_key() {
    if let Some((home, _)) = chosen() {
        let store = MemoryStore::default();
        let mut settings = settings(&home);
        settings.python = script("import os; print('new=' + os.environ['DOTS_BRIDGE_OWNER_KEY'])");
        prepare(&home, &settings).unwrap();
        let rotating = bridge_lock(&settings, "busy").unwrap();
        assert!(serve(&home, &settings, &store, Some(loopback().0)).is_err());
        // Reading the keys would have created them.
        let missing = nunchi_providers::dots::delete_key(&store, &home, &settings, KeyKind::Owner);
        assert!(matches!(missing, Err(KeyError::NotFound(_))));
        drop(rotating);
        let old = Keys::load_or_create(&store, &home, &settings).unwrap();
        println!("old={}", old.owner());
        rotate_key(&store, &home, &settings, KeyKind::Owner).unwrap();
        let restarted = serve(&home, &settings, &store, Some(loopback().0));
        panic!("{:?}", restarted.unwrap_err());
    }
    let home = tempfile::tempdir().unwrap();
    let mut child = child(home.path(), "");
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let old = printed(&mut out, "old=");
    let new = printed(&mut out, "new=");
    assert_eq!(new.len(), old.len());
    assert_ne!(new, old);
    assert!(child.wait().unwrap().success());
}

#[test]
fn process_started_by_an_import_inherits_neither_the_lock_nor_the_socket() {
    let Some(_) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    if let Some((home, _)) = chosen() {
        let (socket, port) = loopback();
        // Keep every inheritable descriptor when spawning the child.
        let source = r#"import os, subprocess, sys
fd = sys.argv[sys.argv.index('--launchd') + 1]
subprocess.run([sys.executable, '-IB', '-c', '''
import os, sys, stat
for fd in os.listdir('/dev/fd'):
    try:
        info = os.fstat(int(fd))
    except OSError:
        continue
    print(f"file={info.st_dev}:{info.st_ino}")
    if fd == sys.argv[1] and stat.S_ISSOCK(info.st_mode):
        print("socket")
print("listed")
''', fd], close_fds=False, check=True)
os._exit(0)
"#;
        return become_bridge(
            &home,
            stand_in(&home, "uvicorn", source),
            Some(socket),
            port,
        );
    }
    let home = tempfile::tempdir().unwrap();
    let mut child = child(home.path(), "");
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(child.wait().unwrap().success());
    let lock = home.path().join("dots/bridge.lock").metadata().unwrap();
    let lock = format!("file={}:{}", lock.dev(), lock.ino());
    assert!(out.lines().any(|line| line == "listed"), "{out}");
    assert!(out.lines().all(|line| line != "socket"), "{out}");
    assert!(out.lines().all(|line| line != lock), "{out}");
}

#[test]
fn library_that_stops_the_bridge_is_logged_without_its_text() {
    let Some(_) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    if let Some((home, case)) = chosen() {
        let (socket, port) = loopback();
        let source = match case.as_str() {
            "text" => "raise SystemExit('library-secret')".to_owned(),
            "object" => "raise SystemExit(('library-secret',))".to_owned(),
            "cycle" => {
                r#"error, cause = RuntimeError('library-secret'), ValueError('library-secret')
error.__cause__, cause.__cause__ = cause, error
raise error
"#
                .to_owned()
            }
            // Starlette hands uvicorn the traceback as text in the same way.
            _ => r#"import traceback
from importlib.metadata import distribution
from types import SimpleNamespace
__path__ = [str(distribution("dots-bridge").locate_file("dots_bridge"))]
from dots_bridge.store import Store
class Settings:
    port = PORT
    from_file = classmethod(lambda cls, path: cls())
def create_app(settings):
    app.state = SimpleNamespace(bridge=SimpleNamespace(store=Store.__new__(Store)))
    return app
async def app(scope, receive, send):
    try:
        raise RuntimeError('library-secret')
    except RuntimeError:
        text = traceback.format_exc()
        await send({'type': 'lifespan.startup.failed', 'message': text})
        raise
"#
            .replace("PORT", &port.to_string()),
        };
        return become_bridge(
            &home,
            stand_in(&home, "dots_bridge", &source),
            Some(socket),
            port,
        );
    }
    let stopped = "ERROR nunchi: a library stopped the bridge [SystemExit < ";
    for (case, kind) in [
        ("text", stopped),
        ("object", stopped),
        ("cycle", "RuntimeError < "),
        ("startup", "RuntimeError < "),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut child = child(home.path(), case);
        std::io::copy(&mut child.stdout.take().unwrap(), &mut std::io::sink()).unwrap();
        child.wait().unwrap();
        let log = log(home.path());
        assert!(!log.contains("library-secret"), "{log}");
        let line = log.lines().find(|line| line.contains(kind));
        assert!(
            line.is_some_and(|line| line.contains("dots_bridge.py:")),
            "{case}: {log}"
        );
    }
}

#[test]
fn pinned_bridge_refuses_a_lock_that_is_not_its_homes() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let mut s = settings(home.path());
    s.python = python.into();
    s.port = loopback().1;
    prepare(home.path(), &s).unwrap();
    // A bridge that accepts the lock stops at this database instead of serving.
    let data = s.directory.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("bridge.sqlite3"), "not a database. ".repeat(256)).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let held = bridge_lock(&s, "busy").unwrap();
    let path = job().log_path(home.path());
    let (lock, moved) = (s.directory.join("bridge.lock"), s.directory.join("moved"));
    let foreign = "the inherited lock is not this home's bridge.lock";
    for (name, refusal) in [
        ("other file", foreign),
        // Opened again, so not the description that holds the lock.
        (
            "opened again",
            "dots-bridge is already running for this home",
        ),
        // From here on it is the held lock, but its name leads elsewhere.
        ("symlinked", foreign),
        ("replaced", foreign),
    ] {
        crate::launchd::Log::open(&path).unwrap();
        let file = match name {
            "other file" => std::fs::File::create(s.directory.join("other.lock")).unwrap(),
            "opened again" => std::fs::File::open(&lock).unwrap(),
            "symlinked" => {
                std::fs::rename(&lock, &moved).unwrap();
                std::os::unix::fs::symlink(&moved, &lock).unwrap();
                held.try_clone().unwrap()
            }
            _ => {
                std::fs::remove_file(&lock).unwrap();
                std::fs::File::create(&lock).unwrap();
                held.try_clone().unwrap()
            }
        };
        // The descriptor to refuse is the bridge's stdin.
        let output = launcher(&s, &keys, Action::Launchd(home.path()))
            .unwrap()
            .args(["--lock", "0", "--launchd", "0"])
            .arg(&path)
            .stdin(file)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{name}");
        let log = log(home.path());
        // The cases share the log.
        let last = log.lines().last().unwrap();
        assert!(
            last.ends_with(&format!("ERROR nunchi: {refusal}")),
            "{name}: {log}"
        );
    }
}

#[test]
fn pinned_bridge_serves_the_handed_over_socket_and_logs_privately() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    if let Some((home, _)) = chosen() {
        let (socket, port) = loopback();
        println!("port={port}");
        return become_bridge(&home, python.into(), Some(socket), port);
    }
    let home = tempfile::tempdir().unwrap();
    let mut child = child(home.path(), "");
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let port: u16 = printed(&mut out, "port=").parse().unwrap();
    // The connection waits in the socket's queue until the bridge accepts it.
    let request = |path: &str, headers: &str| {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    };
    assert!(request("/health", "Connection: close").starts_with("HTTP/1.1 200"));
    assert!(crate::service::bridge_answers(port));
    request("/authorize?code=query-secret", "Connection: close");
    request(
        "/consent?code=query-secret",
        "Connection: close, Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==",
    );
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(143));
    let log = log(home.path());
    assert!(log.contains("Started server process"));
    assert!(!log.contains("query-secret"));
    assert!(!home.path().join("dots/bridge.sock").exists());
}

#[test]
fn pinned_bridge_refuses_a_socket_that_is_not_listening_on_its_port() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    if let Some((home, case)) = chosen() {
        let (listening, port) = loopback();
        let (socket, port) = match case.as_str() {
            "other port" => (listening, loopback().1),
            "all interfaces" => {
                let socket = TcpListener::bind("0.0.0.0:0").unwrap();
                let port = socket.local_addr().unwrap().port();
                (socket, port)
            }
            "not listening" => {
                let bound = tokio::net::TcpSocket::new_v4().unwrap();
                bound.bind("127.0.0.1:0".parse().unwrap()).unwrap();
                let port = bound.local_addr().unwrap().port();
                (bound.as_fd().try_clone_to_owned().unwrap().into(), port)
            }
            _ => panic!("unknown case {case} for {port}"),
        };
        return become_bridge(&home, python.into(), Some(socket), port);
    }
    for case in ["other port", "all interfaces", "not listening"] {
        let home = tempfile::tempdir().unwrap();
        // A full log, so that the refusal is also the record that rotates it.
        let path = job().log_path(home.path());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::File::create(&path)
            .unwrap()
            .set_len(5 << 20)
            .unwrap();
        let mut child = child(home.path(), case);
        let mut out = child.stdout.take().unwrap();
        let (ended, end) = std::sync::mpsc::channel();
        std::thread::spawn(move || ended.send(std::io::copy(&mut out, &mut std::io::sink())));
        // A bridge that accepts the socket serves until it is stopped.
        if end.recv_timeout(Duration::from_secs(60)).is_err() {
            child.kill().unwrap();
        }
        assert_eq!(child.wait().unwrap().code(), Some(1), "{case}");
        let log = log(home.path());
        assert!(
            log.contains("ERROR nunchi: launchd's socket is not"),
            "{log}"
        );
        assert_eq!(log.lines().count(), 1);
        let rotated = path.with_extension("log.1").metadata().unwrap();
        assert_eq!(rotated.len(), 5 << 20);
        assert_eq!(rotated.permissions().mode() & 0o777, 0o600);
        assert!(!home.path().join("dots/bridge.sock").exists());
    }
}

#[test]
fn pinned_bridge_that_cannot_start_logs_where_but_not_the_library_text() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    if let Some((home, _)) = chosen() {
        let (socket, port) = loopback();
        return become_bridge(&home, python.into(), Some(socket), port);
    }
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("dots/data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("bridge.sqlite3"), "not a database. ".repeat(256)).unwrap();
    let mut child = child(home.path(), "");
    std::io::copy(&mut child.stdout.take().unwrap(), &mut std::io::sink()).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
    let log = log(home.path());
    assert!(log.contains("ERROR nunchi: "), "{log}");
    assert!(log.contains("DatabaseError < "), "{log}");
    assert!(!log.contains("file is not a database"), "{log}");
}
