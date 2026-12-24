//! `serve` with a socket like the one launchd hands over. It replaces its process, so each test
//! re-runs itself in a child that becomes the bridge.

use super::*;
use nunchi_providers::keychain::StoreError;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsFd;
use std::process::{Child, ChildStdout, Stdio};
use std::time::Duration;

const HOME: &str = "NUNCHI_DOTS_LAUNCHD_HOME";
const CASE: &str = "NUNCHI_DOTS_LAUNCHD_CASE";

/// Starts the calling test in a child with `case`.
fn child(home: &Path, case: &str) -> Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .env(HOME, home)
        .env(CASE, case)
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The home and case the parent chose, when this process is the child.
fn chosen() -> Option<(PathBuf, String)> {
    Some((std::env::var_os(HOME)?.into(), std::env::var(CASE).unwrap()))
}

/// Serves on `socket`, configured for `port`. Returns only if the bridge could not be started.
fn become_bridge(home: &Path, python: PathBuf, socket: TcpListener, port: u16) {
    let log = job().log_path(home);
    // As `nunchi` does first; the bridge continues the same file.
    crate::launchd::Log::open(&log).unwrap();
    let mut settings = settings(home);
    settings.python = python;
    settings.port = port;
    let store = Spawning {
        inner: MemoryStore::default(),
        fd: socket.as_raw_fd(),
    };
    panic!(
        "{:?}",
        serve(home, &settings, &store, Some(socket)).unwrap_err()
    );
}

/// Starts a process for each access, as the real Keychain does with `security`.
struct Spawning {
    inner: MemoryStore,
    fd: i32,
}

impl Spawning {
    fn spawn(&self) {
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("[ ! -S /dev/fd/{} ]", self.fd)])
            .status()
            .unwrap();
        assert!(status.success(), "a child inherited the socket");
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
fn printed(out: &mut BufReader<ChildStdout>, name: &str) -> String {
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

#[test]
fn only_the_bridge_inherits_the_socket() {
    if let Some((home, _)) = chosen() {
        let (socket, port) = loopback();
        return become_bridge(&home, home.join("python"), socket, port);
    }
    let home = tempfile::tempdir().unwrap();
    let python = home.path().join("python");
    std::fs::write(
        &python,
        "#!/bin/sh\nwhile [ $# -gt 1 ]; do\n\
         [ \"$1\" = --launchd ] && [ -S \"/dev/fd/$2\" ] && echo \"inherited by $$\"\nshift\ndone\n",
    )
    .unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = child(home.path(), "");
    let mut out = BufReader::new(child.stdout.take().unwrap());
    // launchd tracks the pid it started.
    assert_eq!(printed(&mut out, "inherited by "), child.id().to_string());
    assert!(child.wait().unwrap().success());
    let run = Instance::read(&job(), home.path()).unwrap().unwrap();
    assert_eq!(u32::try_from(run.pid).unwrap(), child.id());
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
        return become_bridge(&home, python.into(), socket, port);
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
        return become_bridge(&home, python.into(), socket, port);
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
        return become_bridge(&home, python.into(), socket, port);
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
