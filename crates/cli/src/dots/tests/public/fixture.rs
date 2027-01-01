use super::*;
use std::os::fd::OwnedFd;
use std::process::Child;

pub(super) struct Bridge {
    child: Child,
    pub(super) home: tempfile::TempDir,
    pub(super) port: u16,
    pub(super) keys: Keys,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Bridge {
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
        Some(bridge)
    }
}
