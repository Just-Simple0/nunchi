use super::*;
use std::os::fd::OwnedFd;
use std::process::Child;

pub(super) struct Bridge {
    child: Child,
    pub(super) home: tempfile::TempDir,
    pub(super) port: u16,
    pub(super) keys: Keys,
    pub(super) socket: PathBuf,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Bridge {
    pub(super) fn stop(&mut self) {
        let pid = rustix::process::Pid::from_child(&self.child);
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        assert_eq!(self.child.wait().unwrap().code(), Some(143));
        assert!(!self.socket.exists());
    }

    pub(super) async fn start() -> Option<Self> {
        Self::start_with(|_, _, _| {}).await
    }

    pub(super) async fn start_with(seed: impl FnOnce(&Path, &Settings, &Keys)) -> Option<Self> {
        let Some(python) = std::env::var_os(PYTHON) else {
            eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
            return None;
        };
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let config = Config::parse(&CONFIG.replace("''", "'https://client.example/cb'")).unwrap();
        let mut s = Settings::parse(&config.agents[AGENT], home.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        s.port = listener.local_addr().unwrap().port();
        prepare(home.path(), &s).unwrap();
        let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
        s.python = python.into();
        seed(home.path(), &s, &keys);
        Some(Self::launch(home, (s, keys), listener).await)
    }

    async fn launch(
        home: tempfile::TempDir,
        (s, keys): (Settings, Keys),
        listener: TcpListener,
    ) -> Self {
        let log = job().log_path(home.path());
        crate::launchd::Log::open(&log).unwrap();
        // Only the bridge gets launchd's descriptor budget, not the client.
        let lock = rotate::bridge_lock(&s, "busy").unwrap();
        let cmd = launcher(&s, &keys, Action::Launchd(home.path())).unwrap();
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", "ulimit -Sn 256 || exit 1; exec \"$@\"", "sh"])
            .arg(cmd.get_program())
            .args(cmd.get_args())
            .env_clear()
            .envs(cmd.get_envs().map(|(name, value)| (name, value.unwrap())))
            .args(["--lock", "0", "--launchd", "1"])
            .arg(&log)
            .stdin(lock)
            .stdout(Stdio::from(OwnedFd::from(listener)))
            .spawn()
            .unwrap();
        let bridge = Self {
            child,
            home,
            port: s.port,
            keys,
            socket: s.socket,
        };
        let health = client()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap()
            .get(bridge.url("/health"))
            .header("Connection", "close")
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);
        bridge
    }
}

#[tokio::test]
async fn separate_socket_with_default_venv() {
    separate_socket(false).await;
}

#[tokio::test]
async fn separate_socket_with_external_python() {
    separate_socket(true).await;
}

#[tokio::test]
async fn foreground_serve_uses_private_data_without_launchd_log_permissions() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    for case in ["fresh", "existing", "separate"] {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let mut s = if case == "separate" {
            let raw = format!(
                "{CONFIG}\nbridge_socket='{}/test.sock'",
                home.path().display()
            );
            let config = Config::parse(&raw).unwrap();
            Settings::parse(&config.agents[AGENT], home.path()).unwrap()
        } else {
            settings(home.path())
        };
        prepare(home.path(), &s).unwrap();
        s.python = PathBuf::from(&python);
        let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
        let data = s.directory.join("data");
        if case == "existing" {
            // Same pinned schema and storage key as an existing 0.3.1 installation.
            assert!(
                launcher(&s, &keys, Action::Revoke(home.path()))
                    .unwrap()
                    .stdout(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let lock = rotate::bridge_lock(&s, "busy").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        s.port = listener.local_addr().unwrap().port();
        let mut cmd = launcher(&s, &keys, Action::Serve(home.path())).unwrap();
        drop(listener);
        let child = cmd.args(["--lock", "0"]).stdin(lock).spawn().unwrap();
        let mut bridge = Bridge {
            child,
            home,
            port: s.port,
            keys,
            socket: s.socket,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        // The socket path appears at bind, before listen can accept a request.
        let status = loop {
            if bridge.socket.exists() {
                match bridge.private_status().await {
                    Ok(status) => break status,
                    Err(err) if err.is_connect() => {}
                    Err(err) => panic!("{case}: {err}"),
                }
            }
            assert!(bridge.child.try_wait().unwrap().is_none(), "{case}");
            assert!(Instant::now() < deadline, "{case}");
            tokio::task::yield_now().await;
        };
        assert_eq!(status, 401, "{case}");
        assert_eq!(data.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert!(!job().log_path(bridge.home.path()).exists());
        bridge.stop();
        assert!(data.join("bridge.sqlite3").is_file());
    }
}

async fn separate_socket(external: bool) {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let sockets = tempfile::tempdir_in("/tmp").unwrap();
    nunchi_core::prepare_home(sockets.path()).unwrap();
    let endpoint = if external {
        sockets.path()
    } else {
        home.path()
    }
    .join("test.sock");
    nunchi_core::prepare_home(home.path()).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
    let python = PathBuf::from(python);
    let mut raw = format!("{CONFIG}\nbridge_socket='{}'", endpoint.display());
    if external {
        raw.push_str(&format!("\nbridge_python='{}'", python.display()));
    } else {
        super::super::sandbox::install_venv(&settings(home.path()), &python);
    }
    let config = Config::parse(&raw).unwrap();
    assert_eq!(ready_port(AGENT, &config, home.path()).unwrap(), 8765);
    let mut s = Settings::parse(&config.agents[AGENT], home.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    s.port = listener.local_addr().unwrap().port();
    prepare(home.path(), &s).unwrap();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    let status = launcher(&s, &keys, Action::Revoke(home.path()))
        .unwrap()
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(s.directory.join("data/bridge.sqlite3").exists());
    assert!(!home.path().join("dots/data/bridge.sqlite3").exists());
    let mut bridge = Bridge::launch(home, (s, keys), listener).await;
    assert_eq!(bridge.private_status().await.unwrap(), 401);
    bridge.stop();
    let s = Settings::parse(&config.agents[AGENT], bridge.home.path()).unwrap();
    let result = launcher(&s, &bridge.keys, Action::Revoke(bridge.home.path()))
        .unwrap()
        .output()
        .unwrap();
    assert!(result.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["revoked"], true);
}
