use super::*;
use crate::inbox::token::Token;
use crate::launchd::Instance;
use nunchi_providers::keychain::MemoryStore;
use std::cell::RefCell;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

mod bridge;
mod funnel;

const CONFIG: &str = "[agents.pickle]\ntransport='official'\npublic_host='x'\nlisten_port=18787\n\
                      [agents.duet]\ntransport='official'\npublic_host='x'\nlisten_port=18788\n";

/// launchd as the installer sees it: a job that starts records a new instance.
#[derive(Default)]
struct Fake {
    home: PathBuf,
    loaded: RefCell<BTreeSet<String>>,
    calls: RefCell<Vec<String>>,
    disabled: Option<&'static str>,
    taken: Option<u16>,
    /// Jobs whose label contains this never start.
    dead: Option<&'static str>,
    refuse_bootstrap: Option<&'static str>,
    /// Jobs that end up loaded although their bootstrap reports a failure.
    misreport_bootstrap: Option<&'static str>,
    refuse_bootout: Option<&'static str>,
    /// A job that is loaded again once the daemon is unloaded, which happens last.
    comes_back: Option<String>,
    /// What Tailscale answers; nothing forwarded when unset.
    funnel: Option<Result<&'static [u8], &'static str>>,
}

fn hit(pattern: Option<&str>, label: &str) -> bool {
    pattern.is_some_and(|pattern| label.contains(pattern))
}

impl Fake {
    fn start(&self, label: &str) {
        if hit(self.dead, label) {
            return;
        }
        let name = label.split(HOME_MARK).next().unwrap();
        let job = match name.rsplit_once('.').unwrap() {
            (_, "daemon") => Job::Daemon,
            (_, agent) => Job::serving(agent).unwrap(),
        };
        Instance::record(&job, &self.home).unwrap();
    }

    fn call(&self, action: &str, label: &str) {
        let name = label.split(HOME_MARK).next().unwrap();
        self.calls.borrow_mut().push(format!("{action} {name}"));
    }

    fn take_calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

impl Host for Fake {
    fn loaded(&self, label: &str) -> anyhow::Result<bool> {
        Ok(self.loaded.borrow().contains(label))
    }
    fn disabled(&self, label: &str) -> anyhow::Result<bool> {
        Ok(hit(self.disabled, label))
    }
    fn bootstrap(&self, plist: &Path) -> anyhow::Result<()> {
        let label = plist.file_stem().unwrap().to_str().unwrap();
        self.call("bootstrap", label);
        ensure!(!hit(self.refuse_bootstrap, label), "refused");
        self.loaded.borrow_mut().insert(label.to_owned());
        self.start(label);
        ensure!(!hit(self.misreport_bootstrap, label), "misreported");
        Ok(())
    }
    fn bootout(&self, label: &str) -> anyhow::Result<()> {
        self.call("bootout", label);
        ensure!(!hit(self.refuse_bootout, label), "refused");
        self.loaded.borrow_mut().remove(label);
        if label.contains("daemon") {
            self.loaded.borrow_mut().extend(self.comes_back.clone());
        }
        Ok(())
    }
    fn terminate(&self, label: &str) -> anyhow::Result<()> {
        self.call("terminate", label);
        self.start(label);
        Ok(())
    }
    fn port_in_use(&self, port: u16) -> bool {
        self.taken == Some(port)
    }
    fn answers(&self, _: &Probe) -> bool {
        true
    }
    fn funnel_status(&self) -> anyhow::Result<Vec<u8>> {
        let answer = self.funnel.unwrap_or(Ok(b"{}"));
        answer.map(Into::into).map_err(anyhow::Error::msg)
    }
    fn wait(
        &self,
        _: Duration,
        check: &mut dyn FnMut() -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        check()
    }
}

fn uninstall(service: &Service) -> anyhow::Result<()> {
    service.uninstall(service.hold()?)
}

fn check(service: &Service) -> anyhow::Result<Option<String>> {
    service.funnel_check(&service.present()?)
}

struct Rig {
    dir: tempfile::TempDir,
    store: Arc<MemoryStore>,
    fake: Fake,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("config.toml"), CONFIG).unwrap();
        std::fs::write(dir.path().join("build"), "one").unwrap();
        let store = Arc::new(MemoryStore::default());
        for agent in ["pickle", "duet"] {
            let token = Token::in_home(agent.into(), &home, store.clone()).unwrap();
            token.issue(false, false).unwrap();
        }
        let home = home.canonicalize().unwrap();
        let fake = Fake {
            home,
            ..Fake::default()
        };
        Self { dir, store, fake }
    }

    fn agents_dir(&self) -> PathBuf {
        self.dir.path().join("LaunchAgents")
    }

    fn service(&self) -> Service<'_> {
        let store = self.store.clone();
        Service::new(&self.fake.home, self.agents_dir(), &self.fake, store).unwrap()
    }

    fn install(&self, agents: &[&str]) -> anyhow::Result<()> {
        let agents: Vec<_> = agents.iter().map(|agent| (*agent).to_owned()).collect();
        // The daemon check needs a runtime, which `nunchi` provides.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _guard = runtime.enter();
        self.service()
            .install(&agents, &self.dir.path().join("build"))
    }

    /// Every file below the test directory with its contents, for before/after comparison.
    fn snapshot(&self) -> Vec<(PathBuf, u32, Vec<u8>)> {
        let mut found = Vec::new();
        let mut dirs = vec![self.dir.path().to_owned()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let mode = path.metadata().unwrap().mode();
                let contents = if path.is_dir() {
                    dirs.push(path.clone());
                    Vec::new()
                } else {
                    std::fs::read(&path).unwrap()
                };
                found.push((path, mode, contents));
            }
        }
        found.sort();
        found
    }

    fn plists(&self) -> usize {
        std::fs::read_dir(self.agents_dir()).map_or(0, Iterator::count)
    }

    /// Installing `agents` fails and leaves files and launchd exactly as they were.
    fn refuses(&self, agents: &[&str]) {
        let before = self.snapshot();
        let loaded = self.fake.loaded.borrow().clone();
        self.fake.take_calls();
        assert!(self.install(agents).is_err());
        assert_eq!(self.fake.take_calls(), [""; 0]);
        assert_eq!(*self.fake.loaded.borrow(), loaded);
        assert!(self.snapshot() == before);
    }
}

#[test]
fn fresh_install_loads_private_files_and_answers_as_healthy() {
    let rig = Rig::new();
    rig.install(&["pickle", "duet"]).unwrap();
    assert_eq!(
        rig.fake.take_calls(),
        [
            "bootstrap dev.nunchi.daemon",
            "bootstrap dev.nunchi.inbox.duet",
            "bootstrap dev.nunchi.inbox.pickle"
        ]
    );
    let service = rig.service();
    let mode = |path: &Path| path.metadata().unwrap().mode() & 0o777;
    assert_eq!(mode(&service.binary()), 0o700);
    assert_eq!(mode(service.binary().parent().unwrap()), 0o700);
    assert_eq!(std::fs::read(service.binary()).unwrap(), b"one");
    for job in service.present().unwrap() {
        assert_eq!(mode(&service.plist_path(&job)), 0o600);
    }
    assert!(service.status().unwrap());
}

#[test]
fn answer_on_the_port_of_a_job_without_a_record_is_not_healthy() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    let pickle = Job::Inbox("pickle".into());
    assert!(rig.service().job_state(&pickle).unwrap().answering);
    Instance::remove(&pickle, &rig.fake.home).unwrap();
    assert!(!rig.service().job_state(&pickle).unwrap().answering);
    assert!(!rig.service().status().unwrap());
}

#[test]
fn status_reports_a_log_file_its_job_would_refuse() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    let log = Job::Inbox("pickle".into()).log_path(&rig.fake.home);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "").unwrap();
    assert!(rig.service().status().unwrap());
    std::fs::remove_file(&log).unwrap();
    std::os::unix::fs::symlink(rig.dir.path().join("build"), &log).unwrap();
    assert!(!rig.service().status().unwrap());
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    assert!(!rig.service().status().unwrap());
}

#[test]
fn job_that_is_neither_installed_nor_loaded_has_no_log_problem() {
    let rig = Rig::new();
    let log = Job::Daemon.log_path(&rig.fake.home);
    std::fs::create_dir_all(&log).unwrap();
    let service = rig.service();
    let state = service.job_state(&Job::Daemon).unwrap();
    assert_eq!(service.log_problem(&Job::Daemon, &state).unwrap(), None);
}

#[test]
fn relative_path_entry_is_not_searched_for_tailscale() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let program = dir.path().join("tailscale");
    std::fs::write(&program, "").unwrap();
    std::fs::set_permissions(&program, PermissionsExt::from_mode(0o700)).unwrap();
    let relative = Path::new(dir.path().file_name().unwrap());
    let found = host::tailscale(relative.as_os_str());
    assert!(
        found.as_ref().is_none_or(|found| found.is_absolute()),
        "{found:?}"
    );
    let absolute = dir.path().canonicalize().unwrap();
    assert_eq!(
        host::tailscale(absolute.as_os_str()),
        Some(absolute.join("tailscale"))
    );
}

#[test]
fn job_that_comes_back_after_its_removal_keeps_the_binary() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    let label = rig.service().label(&Job::Inbox("pickle".into()));
    rig.fake.comes_back = Some(label.clone());
    let err = uninstall(&rig.service()).unwrap_err().to_string();
    assert_eq!(err.matches(&label).count(), 1, "{err}");
    assert!(rig.service().binary().exists());
    rig.fake.comes_back = None;
    uninstall(&rig.service()).unwrap();
    assert!(!rig.service().binary().exists());
    assert!(rig.service().present().unwrap().is_empty());
}

#[test]
fn job_that_comes_back_after_leaving_the_config_is_still_seen() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    std::fs::write(rig.fake.home.join("config.toml"), "").unwrap();
    let label = rig.service().label(&Job::Inbox("pickle".into()));
    rig.fake.comes_back = Some(label.clone());
    let err = uninstall(&rig.service()).unwrap_err().to_string();
    assert_eq!(err.matches(&label).count(), 1, "{err}");
    assert!(rig.service().binary().exists());
}

#[test]
fn job_that_failed_to_stop_and_is_still_there_is_named_once() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.refuse_bootout = Some("inbox.pickle");
    let label = rig.service().label(&Job::Inbox("pickle".into()));
    let err = uninstall(&rig.service()).unwrap_err().to_string();
    assert_eq!(err.matches(&label).count(), 1, "{err}");
    assert!(err.contains("refused"), "{err}");
}

#[test]
fn locked_home_refuses_install_and_uninstall() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    let lock = File::open(&rig.fake.home).unwrap();
    lock.lock().unwrap();
    rig.refuses(&["pickle"]);
    let before = rig.snapshot();
    assert!(confirm_uninstall(&rig.service(), |_| panic!("asked to confirm")).is_err());
    assert_eq!(rig.fake.take_calls(), [""; 0]);
    assert!(rig.snapshot() == before);
    lock.unlock().unwrap();
    uninstall(&rig.service()).unwrap();
}

#[test]
fn released_home_lock_is_free_even_while_a_copied_descriptor_is_open() {
    let rig = Rig::new();
    let guard = rig.service().exclusive().unwrap();
    // A child spawned meanwhile holds a copy of the descriptor; it must not keep the lock.
    let copy = guard.0.try_clone().unwrap();
    drop(guard);
    rig.service().exclusive().unwrap();
    drop(copy);
}

#[test]
fn update_replaces_the_binary_and_restarts_every_job_without_unloading() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.take_calls();
    let binary = rig.service().binary();
    let inode = binary.metadata().unwrap().ino();
    let mut running = File::open(&binary).unwrap();
    std::fs::write(rig.dir.path().join("build"), "two").unwrap();
    rig.install(&["pickle", "duet"]).unwrap();
    assert_eq!(
        rig.fake.take_calls(),
        [
            "terminate dev.nunchi.daemon",
            "terminate dev.nunchi.inbox.pickle",
            "bootstrap dev.nunchi.inbox.duet"
        ]
    );
    assert_eq!(std::fs::read(&binary).unwrap(), b"two");
    assert_ne!(binary.metadata().unwrap().ino(), inode);
    // A process still running the old build keeps its own file.
    assert_eq!(std::io::read_to_string(&mut running).unwrap(), "one");
}

#[test]
fn installing_from_the_installed_binary_keeps_its_contents() {
    let rig = Rig::new();
    rig.install(&[]).unwrap();
    let service = rig.service();
    service.replace_binary(&service.binary()).unwrap();
    assert_eq!(std::fs::read(service.binary()).unwrap(), b"one");
}

#[test]
fn invalid_input_changes_nothing() {
    let rig = Rig::new();
    rig.refuses(&["muse"]);
    let config = rig.fake.home.join("config.toml");
    for text in [
        CONFIG.replace("18788", "18787"),
        format!("{CONFIG}[agents.nobody]\ntransport='private'"),
        "[agents.pickle]\ntransport='private'\n[agents.duet]\ntransport='official'".into(),
        "not toml".into(),
    ] {
        std::fs::write(&config, text).unwrap();
        rig.refuses(&["pickle", "duet"]);
    }
    std::fs::write(&config, CONFIG).unwrap();
    let service = rig.service();
    let digest = account_home(&service.home).unwrap().1;
    rig.store.delete(&format!("inbox-duet{digest}")).unwrap();
    rig.refuses(&["pickle", "duet"]);
}

#[test]
fn port_or_job_that_is_not_ours_to_take_is_refused() {
    let mut rig = Rig::new();
    rig.fake.taken = Some(18787);
    rig.refuses(&["pickle"]);
    rig.fake.taken = None;
    rig.fake.disabled = Some("inbox.pickle");
    rig.refuses(&["pickle"]);
    rig.fake.disabled = None;
    rig.install(&["pickle"]).unwrap();
    // launchd holds the port of a loaded job.
    rig.fake.taken = Some(18787);
    rig.install(&["pickle"]).unwrap();
}

#[test]
fn daemon_outside_launchd_is_refused() {
    let rig = Rig::new();
    let lock = File::create(rig.fake.home.join("daemon.lock")).unwrap();
    lock.lock().unwrap();
    rig.refuses(&[]);
    drop(lock);
    let socket = nunchi_core::socket_path(&rig.fake.home);
    let _daemon = std::os::unix::net::UnixListener::bind(socket).unwrap();
    // Listening in this process, which no loaded job has recorded.
    let refused = || {
        assert!(rig.install(&[]).is_err());
        assert_eq!(rig.fake.take_calls(), [""; 0]);
    };
    refused();
    let service = rig.service();
    Instance::record(&Job::Daemon, &rig.fake.home).unwrap();
    refused();
    let label = service.label(&Job::Daemon);
    let plist = plist::render(&Job::Daemon, &label, &service.binary(), &service.home, None);
    std::fs::create_dir(rig.agents_dir()).unwrap();
    std::fs::write(service.plist_path(&Job::Daemon), plist.unwrap()).unwrap();
    rig.fake.loaded.borrow_mut().insert(label);
    // The same listener is ours once the loaded job recorded this process.
    rig.install(&[]).unwrap();
    std::fs::write(Job::Daemon.instance_path(&rig.fake.home), "1 1").unwrap();
    rig.fake.take_calls();
    refused();
}

#[test]
fn update_refuses_to_drop_an_agent_or_change_a_loaded_job() {
    let rig = Rig::new();
    rig.install(&["pickle", "duet"]).unwrap();
    rig.refuses(&["duet"]);
    let config = CONFIG.replace("18787", "18789");
    std::fs::write(rig.fake.home.join("config.toml"), config).unwrap();
    rig.refuses(&["pickle", "duet"]);
    std::fs::write(rig.fake.home.join("config.toml"), CONFIG).unwrap();
    // Loaded without a plist, launchd may be running anything.
    std::fs::remove_file(rig.service().plist_path(&Job::Daemon)).unwrap();
    rig.refuses(&["pickle", "duet"]);
}

#[test]
fn failed_fresh_install_removes_what_it_created() {
    for (dead, refuse_bootstrap) in [(Some("inbox.pickle"), None), (None, Some("inbox.pickle"))] {
        let mut rig = Rig::new();
        rig.fake.dead = dead;
        rig.fake.refuse_bootstrap = refuse_bootstrap;
        assert!(rig.install(&["pickle"]).is_err());
        assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::new());
        assert_eq!(rig.plists(), 0);
        assert!(!rig.service().binary().exists());
        assert!(rig.fake.home.join("config.toml").exists());
    }
}

#[test]
fn job_that_is_loaded_although_its_bootstrap_failed_is_left_running() {
    // launchd reports the same whether this run loaded the job or someone else just did.
    for had_plist in [false, true] {
        let mut rig = Rig::new();
        if had_plist {
            rig.install(&["pickle"]).unwrap();
            rig.fake.loaded.borrow_mut().clear();
            rig.fake.take_calls();
        }
        rig.fake.misreport_bootstrap = Some("inbox.pickle");
        let err = format!("{:#}", rig.install(&["pickle"]).unwrap_err());
        assert_eq!(
            rig.fake.take_calls(),
            [
                "bootstrap dev.nunchi.daemon",
                "bootstrap dev.nunchi.inbox.pickle",
                "bootout dev.nunchi.daemon"
            ]
        );
        let service = rig.service();
        let pickle = Job::Inbox("pickle".into());
        let label = service.label(&pickle);
        assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::from([label.clone()]));
        assert!(err.contains(&format!("{label} is loaded")), "{err}");
        // The job still needs its plist and the binary, and a later install takes it over.
        assert!(service.plist_path(&pickle).exists());
        assert!(service.binary().exists());
        rig.fake.misreport_bootstrap = None;
        rig.install(&["pickle"]).unwrap();
        assert!(rig.service().status().unwrap());
    }
}

#[test]
fn rolled_back_install_says_so_and_points_to_the_funnel() {
    let advice = "tailscale funnel status";
    for (dead, refuse_bootstrap) in [(Some("inbox.pickle"), None), (None, Some("inbox.pickle"))] {
        let mut rig = Rig::new();
        rig.fake.dead = dead;
        rig.fake.refuse_bootstrap = refuse_bootstrap;
        let err = format!("{:#}", rig.install(&["pickle"]).unwrap_err());
        assert!(err.contains("rolled back"), "{err}");
        assert!(err.contains(advice), "{err}");
        assert!(err.contains(&rig.service().label(&Job::Daemon)), "{err}");
    }
    // Nothing was added, and launchd still holds every port.
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.dead = Some("daemon");
    let err = format!("{:#}", rig.install(&["pickle"]).unwrap_err());
    assert!(
        !err.contains("rolled back") && !err.contains(advice),
        "{err}"
    );
}

#[test]
fn failed_update_removes_only_the_added_job() {
    let mut rig = Rig::new();
    rig.install(&["duet"]).unwrap();
    let before = rig.fake.loaded.borrow().clone();
    rig.fake.dead = Some("inbox.pickle");
    assert!(rig.install(&["pickle", "duet"]).is_err());
    assert_eq!(*rig.fake.loaded.borrow(), before);
    assert_eq!(rig.plists(), 2);
    assert!(rig.service().binary().exists());
}

#[test]
fn failed_install_keeps_a_plist_that_was_already_there() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.loaded.borrow_mut().clear();
    rig.fake.dead = Some("inbox.pickle");
    assert!(rig.install(&["pickle"]).is_err());
    assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::new());
    assert_eq!(rig.plists(), 2);
    assert!(rig.service().binary().exists());
}

#[test]
fn answer_from_a_process_that_did_not_restart_is_not_success() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.dead = Some("daemon");
    let err = rig.install(&["pickle"]).unwrap_err();
    let log = Job::Daemon.log_path(&rig.fake.home);
    assert!(err.to_string().contains(log.to_str().unwrap()));
    assert_eq!(rig.plists(), 2);
    assert_eq!(rig.fake.loaded.borrow().len(), 2);
}

#[test]
fn rollback_that_cannot_unload_keeps_the_files_of_the_job() {
    let mut rig = Rig::new();
    rig.fake.dead = Some("daemon");
    rig.fake.refuse_bootout = Some("daemon");
    assert!(rig.install(&["pickle"]).is_err());
    assert!(rig.service().plist_path(&Job::Daemon).exists());
    assert_eq!(rig.plists(), 1);
    assert!(rig.service().binary().exists());
}

#[test]
fn rollback_names_each_job_it_could_not_stop_once() {
    let mut rig = Rig::new();
    rig.fake.dead = Some("inbox.pickle");
    for (refuse_bootout, left) in [
        ("dev.nunchi", vec![Job::Daemon, Job::Inbox("pickle".into())]),
        ("inbox.pickle", vec![Job::Inbox("pickle".into())]),
    ] {
        rig.fake.refuse_bootout = Some(refuse_bootout);
        let err = format!("{:#}", rig.install(&["pickle"]).unwrap_err());
        let service = rig.service();
        for job in &left {
            let label = service.label(job);
            assert_eq!(err.matches(&label).count(), 1, "{err}");
            assert!(err.contains(&format!("could not stop {label}")), "{err}");
        }
        // Only the second run stops anything.
        assert_eq!(err.contains("rolled back"), left.len() == 1, "{err}");
        assert!(!err.contains("no job"), "{err}");
        assert!(err.contains("tailscale funnel status"), "{err}");
        rig.fake.loaded.borrow_mut().clear();
    }
}

#[test]
fn uninstall_keeps_a_job_that_did_not_stop_and_can_run_again() {
    let mut rig = Rig::new();
    rig.install(&["pickle", "duet"]).unwrap();
    rig.fake.refuse_bootout = Some("inbox.pickle");
    assert!(uninstall(&rig.service()).is_err());
    let pickle = Job::Inbox("pickle".into());
    assert_eq!(rig.plists(), 1);
    assert!(rig.service().plist_path(&pickle).exists());
    assert!(rig.service().binary().exists());
    assert!(!rig.service().status().unwrap());

    rig.fake.refuse_bootout = None;
    for _ in 0..2 {
        uninstall(&rig.service()).unwrap();
        assert_eq!(rig.plists(), 0);
        assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::new());
        assert!(!rig.service().binary().exists());
        assert!(rig.fake.home.join("config.toml").exists());
    }
}

#[test]
fn uninstall_refuses_a_piped_confirmation_and_changes_nothing() {
    const SENTINEL: &str = "NUNCHI_SERVICE_PIPED_CHILD";
    if std::env::var_os(SENTINEL).is_some() {
        let rig = Rig::new();
        rig.install(&["pickle"]).unwrap();
        rig.fake.take_calls();
        let loaded = rig.fake.loaded.borrow().clone();
        let before = rig.snapshot();
        // `main` turns every error into exit code 1.
        let err = execute(Command::Uninstall, &rig.service()).unwrap_err();
        assert!(err.to_string().contains("interactive terminal"), "{err}");
        assert_eq!(rig.fake.take_calls(), [""; 0]);
        assert_eq!(*rig.fake.loaded.borrow(), loaded);
        assert!(rig.snapshot() == before);
        return;
    }
    // The answer is there to read, so only the terminal check can refuse it.
    let (stdin, mut answer) = std::io::pipe().unwrap();
    std::io::Write::write_all(&mut answer, b"yes\n").unwrap();
    drop(answer);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .env(SENTINEL, "1")
        .args(["--exact", std::thread::current().name().unwrap()])
        .stdin(stdin)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains(" 1 passed"),
        "{stdout}"
    );
}

#[test]
fn homes_have_separate_labels_and_do_not_see_each_other() {
    let (one, two) = (Rig::new(), Rig::new());
    one.install(&["pickle"]).unwrap();
    let service = |home: &Path, suffix: Option<&str>| {
        let mut service =
            Service::new(home, one.agents_dir(), &one.fake, one.store.clone()).unwrap();
        if let Some(suffix) = suffix {
            service.suffix = suffix.into();
        }
        service
    };
    assert_eq!(one.service().present().unwrap().len(), 2);
    assert!(service(&two.fake.home, None).present().unwrap().is_empty());
    let default = service(&two.fake.home, Some(""));
    assert!(default.present().unwrap().is_empty());
    assert_eq!(default.label(&Job::Daemon), "dev.nunchi.daemon");
    let inbox = Job::Inbox("pickle".into());
    assert_eq!(default.label(&inbox), "dev.nunchi.inbox.pickle");
    assert_eq!(default.job("dev.nunchi.inbox.pickle"), Some(inbox));
    let bridge = Job::Bridge("dots".into());
    assert_eq!(default.label(&bridge), "dev.nunchi.bridge.dots");
    assert_eq!(default.job("dev.nunchi.bridge.dots"), Some(bridge));
}

#[test]
fn plist_escapes_values_and_holds_the_loopback_socket() {
    let render = |job: &Job, home: &str, port| {
        let home = Path::new(home);
        plist::render(job, "label", &home.join("bin/nunchi"), home, port)
    };
    let inbox = Job::Inbox("pickle".into());
    let text = render(&inbox, "/tmp/a&b<c>", Some(18787)).unwrap();
    assert!(!text.contains("a&b"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("job.plist");
    std::fs::write(&path, &text).unwrap();
    assert_eq!(plist::port(&text), Some(18787));
    let daemon = render(&Job::Daemon, "/tmp/home", None).unwrap();
    assert_eq!(plist::port(&daemon), None);
    assert!(!daemon.contains("Sockets"));
    assert!(render(&inbox, "/tmp/a\nb", None).is_err());

    // Read it back the way macOS does.
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(&path)
            .output()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "Label": "label",
                "ProgramArguments":
                    ["/tmp/a&b<c>/bin/nunchi", "inbox", "serve", "pickle", "--launchd"],
                "EnvironmentVariables": {"NUNCHI_HOME": "/tmp/a&b<c>"},
                "KeepAlive": true,
                "ThrottleInterval": 60,
                "ExitTimeOut": 40,
                "Umask": 0o077,
                "StandardOutPath": "/dev/null",
                "StandardErrorPath": "/dev/null",
                "Sockets": {"http": {
                    "SockNodeName": "127.0.0.1",
                    "SockServiceName": "18787",
                    "SockFamily": "IPv4",
                    "SockType": "stream"
                }}
            })
        );
    }
}

#[test]
fn plists_of_installed_daemon_and_inbox_jobs_keep_their_bytes() {
    use sha2::{Digest, Sha256};
    // An update refuses a job whose plist differs, so a change here makes users uninstall first.
    let home = Path::new("/Users/me/.nunchi");
    for (job, label, port, digest) in [
        (
            Job::Daemon,
            "dev.nunchi.daemon",
            None,
            "dae6e04545100f444c5c45807375ef50380318df2536ecc5e3a47b96adb073ed",
        ),
        (
            Job::Inbox("pickle".into()),
            "dev.nunchi.inbox.pickle",
            Some(8787),
            "33a39ef34e1c160eb21cfb5e3cbfd5d24f2534c70c8afe9647deb41950eed9d6",
        ),
    ] {
        let text = plist::render(&job, label, &home.join("bin/nunchi"), home, port).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(text)), digest, "{label}");
    }
}

#[test]
fn port_is_in_use_only_while_a_process_listens() {
    for address in ["127.0.0.1:0", "0.0.0.0:0"] {
        let listener = std::net::TcpListener::bind(address).unwrap();
        assert!(Mac.port_in_use(listener.local_addr().unwrap().port()));
    }
    // Reserved (tcpmux), so unlike a port just released, no parallel test can get it.
    assert!(!Mac.port_in_use(1));
}

#[test]
fn port_with_only_closed_connections_is_not_in_use() {
    // A child another test is starting holds a copy of the listener for a moment.
    if crate::testing::rerun_alone() {
        return;
    }
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let mut client = std::net::TcpStream::connect(address).unwrap();
    // The side that closes first keeps the port.
    drop(listener.accept().unwrap());
    assert_eq!(std::io::read_to_string(&mut client).unwrap(), "");
    drop((client, listener));
    // Without SO_REUSEADDR, which std sets, the leftover connection blocks a bind.
    let plain = tokio::net::TcpSocket::new_v4().unwrap();
    assert!(plain.bind(address).is_err());
    assert!(!Mac.port_in_use(address.port()));
}
