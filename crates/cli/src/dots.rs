use std::io::{IsTerminal, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, ensure};
use nunchi_core::config::Config;
use nunchi_providers::dots::{Dots, Keys, Settings};
use nunchi_providers::keychain::{Keychain, SecretStore};
use rustix::io::{FdFlags, fcntl_setfd};

use crate::launchd::{Instance, Job};

mod launcher;
mod rotate;
pub(super) mod versions;
use launcher::{Action, launcher, prepare};

const AGENT: &str = "dots";

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Run dots-bridge in the foreground
    Serve {
        /// Run as a launchd job: adopt its socket and log to a file
        #[arg(long, hide = true)]
        launchd: bool,
    },
    /// Revoke all local OAuth grants and subscriptions while serve is stopped
    Revoke,
    /// List active subscriptions over the private Unix socket
    Subscriptions,
    /// Display the OAuth consent key on a terminal only
    OwnerKey,
    /// Delete one dots key of this home from the Keychain while serve is stopped
    RotateKey {
        /// Which of the three keys to delete
        #[arg(value_enum)]
        key: rotate::KeyName,
    },
}

pub(super) fn run(command: Command, home: &Path) -> anyhow::Result<()> {
    dispatch(command, home, Arc::new(Keychain))
}

/// The launchd job that runs `serve`.
pub(super) fn job() -> Job {
    Job::Bridge(AGENT.into())
}

fn settings(agent: &str, config: &Config, home: &Path) -> anyhow::Result<Settings> {
    let section = config
        .agents
        .get(agent)
        .with_context(|| format!("missing [agents.{agent}] in config.toml"))?;
    Ok(Settings::parse(section, home)?)
}

/// The port `serve` would listen on, once the agent has everything `serve` needs to start.
/// Missing keys are fine: `serve` creates them.
pub(super) fn ready_port(agent: &str, config: &Config, home: &Path) -> anyhow::Result<u16> {
    let settings = settings(agent, config, home)?;
    launcher::require_runtime(home, &settings)?;
    Ok(settings.port)
}

fn dispatch(command: Command, home: &Path, store: Arc<dyn SecretStore>) -> anyhow::Result<()> {
    if matches!(command, Command::OwnerKey) {
        ensure!(
            std::io::stdout().is_terminal(),
            "dots owner-key requires a TTY on stdout"
        );
    }
    let settings = settings(AGENT, &Config::load(home)?, home)?;
    match command {
        Command::RotateKey { key } => {
            prepare(home, &settings)?;
            let (account, next) = rotate::rotate_key(&*store, home, &settings, key.into())?;
            let mut out = std::io::stdout().lock();
            writeln!(out, "removed Keychain item {account} (service nunchi)")?;
            writeln!(out, "{next}")?;
            Ok(())
        }
        Command::Subscriptions => {
            let dots = Dots::new(settings, store.clone(), home);
            // The Dots CLI runs on a blocking worker inside the CLI runtime.
            let rows = tokio::runtime::Handle::current().block_on(dots.subscriptions())?;
            let mut out = std::io::stdout().lock();
            for row in rows {
                writeln!(
                    out,
                    "{}\t{}\t{}",
                    super::terminal_text(&row.id),
                    super::terminal_text(&row.channel),
                    super::terminal_text(&row.expires_at)
                )?;
            }
            Ok(())
        }
        Command::OwnerKey => {
            let keys = load(home, &settings, &*store)?;
            writeln!(std::io::stdout().lock(), "{}", keys.owner())?;
            Ok(())
        }
        Command::Serve { launchd } => {
            // Protect launchd's descriptor from the probe as well as Keychain children.
            // Defer reporting a handover error until after the read-only preflight.
            let adopted = launchd.then(|| crate::launchd::listener(settings.port));
            launcher::require_runtime(home, &settings)?;
            let Some(socket) = adopted else {
                return serve(home, &settings, &*store, None);
            };
            let log = crate::job_log(&job(), home)?;
            socket
                .and_then(|socket| serve(home, &settings, &*store, Some(socket)))
                .inspect_err(|err| log.error(&format!("{err:#}")))
        }
        Command::Revoke => {
            launcher::require_runtime(home, &settings)?;
            prepare(home, &settings)?;
            let lock = rotate::maintenance_lock(&settings)?;
            rotate::refuse_damaged(&settings)?;
            let keys = Keys::load_or_create(&*store, home, &settings)?;
            execute(launcher(&settings, &keys, Action::Revoke(home))?, lock)
        }
    }
}

fn load(home: &Path, settings: &Settings, store: &dyn SecretStore) -> anyhow::Result<Keys> {
    prepare(home, settings)?;
    Ok(Keys::load_or_create(store, home, settings)?)
}

/// Becomes the bridge. `adopted` is the close-on-exec socket launchd holds for it, if any.
fn serve(
    home: &Path,
    settings: &Settings,
    store: &dyn SecretStore,
    adopted: Option<TcpListener>,
) -> anyhow::Result<()> {
    prepare(home, settings)?;
    // Before the keys: a rotation must not delete one between here and the bridge's exit.
    let lock = rotate::bridge_lock(
        settings,
        "dots-bridge is already running for this home, or a key rotation or revoke is in progress",
    )?;
    let keys = Keys::load_or_create(store, home, settings)?;
    let action = match adopted {
        Some(_) => Action::Launchd(home),
        None => Action::Serve(home),
    };
    let mut bridge = launcher(settings, &keys, action)?;
    bridge.arg("--lock").arg(lock.as_raw_fd().to_string());
    if let Some(socket) = &adopted {
        let job = job();
        bridge
            .arg("--launchd")
            .arg(socket.as_raw_fd().to_string())
            .arg(job.log_path(home));
        // The bridge keeps this pid and socket.
        Instance::record(&job, home)?;
    }
    if let Some(socket) = &adopted {
        fcntl_setfd(socket, FdFlags::empty())?;
    }
    execute(bridge, lock)
}

fn execute(mut bridge: std::process::Command, lock: std::fs::File) -> anyhow::Result<()> {
    // Only the final exec inherits the flock, through sandbox-exec and Python.
    fcntl_setfd(&lock, FdFlags::empty())?;
    // Keep the bridge's stdout, signals and exit status intact.
    Err(bridge.exec()).context("starting dots-bridge through /usr/bin/sandbox-exec")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_providers::keychain::MemoryStore;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// Names the python of a dots-bridge@46010a7 venv; tests that need it are skipped without.
    /// CI looks for their "skipped: set" to fail instead.
    const PYTHON: &str = "NUNCHI_DOTS_BRIDGE_PYTHON";

    pub(super) const CONFIG: &str = "[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\nredirect_uri=''";

    pub(super) fn settings(home: &Path) -> Settings {
        let config = Config::parse(CONFIG).unwrap();
        Settings::parse(&config.agents["dots"], home).unwrap()
    }

    #[test]
    fn symlinked_dots_directory_is_rejected_before_key_access() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let s = settings(home.path());
        std::os::unix::fs::symlink(other.path(), &s.directory).unwrap();
        assert!(prepare(home.path(), &s).is_err());
    }

    #[test]
    fn launcher_replaces_private_files_and_only_passes_keys_in_environment() {
        let home = tempfile::tempdir().unwrap();
        let s = settings(home.path());
        prepare(home.path(), &s).unwrap();
        let dir = &s.directory;
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let config = dir.join("bridge.toml");
        let script = dir.join("serve.py");
        for path in [&config, &script] {
            std::fs::write(path, "old").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
        std::fs::create_dir_all(s.python.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("/usr/bin/true", &s.python).unwrap();
        let cmd = launcher(&s, &keys, Action::Serve(home.path())).unwrap();
        assert_eq!(cmd.get_program(), "/usr/bin/sandbox-exec");
        assert_eq!(
            cmd.get_args()
                .skip_while(|a| *a != s.python)
                .collect::<Vec<_>>(),
            [
                dir.join("venv/bin/python").as_os_str(),
                std::ffi::OsStr::new("-I"),
                std::ffi::OsStr::new("-B"),
                script.as_os_str(),
                std::ffi::OsStr::new("--config"),
                config.as_os_str(),
                std::ffi::OsStr::new("--socket"),
                s.socket.as_os_str()
            ]
        );
        let env = cmd.get_envs().collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(env.len(), 6);
        for (path, expected) in [
            (&config, s.bridge_config()),
            (&script, include_str!("dots/serve.py").to_owned()),
        ] {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            let text = std::fs::read_to_string(path).unwrap();
            for name in [
                "DOTS_BRIDGE_OWNER_KEY",
                "DOTS_BRIDGE_API_KEY",
                "DOTS_BRIDGE_STORAGE_KEY",
            ] {
                let key = env[std::ffi::OsStr::new(name)].unwrap().to_str().unwrap();
                assert!(!text.contains(key));
            }
            assert!(text == expected);
        }
    }

    #[test]
    fn revoke_uses_local_database_with_private_config() {
        use std::ffi::OsStr;
        let home = tempfile::tempdir().unwrap();
        let s = settings(home.path());
        prepare(home.path(), &s).unwrap();
        let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
        std::fs::create_dir_all(s.python.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("/usr/bin/true", &s.python).unwrap();
        let cmd = launcher(&s, &keys, Action::Revoke(home.path())).unwrap();
        let config = s.directory.join("bridge.toml");
        assert_eq!(cmd.get_program(), "/usr/bin/sandbox-exec");
        assert_eq!(
            cmd.get_args()
                .skip_while(|a| *a != s.python)
                .collect::<Vec<_>>(),
            [
                s.python.as_os_str(),
                OsStr::new("-I"),
                OsStr::new("-B"),
                OsStr::new("-m"),
                OsStr::new("dots_bridge"),
                OsStr::new("--config"),
                config.as_os_str(),
                OsStr::new("revoke")
            ]
        );
        assert_eq!(
            config.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(std::fs::read_to_string(config).unwrap() == s.bridge_config());
    }

    mod environment;
    pub(super) mod launchd;
    mod owner_key;
    mod public;
    mod revoke;
    mod sandbox;
    mod storage;
    mod versions;
}
