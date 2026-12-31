use std::io::{IsTerminal, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, ensure};
use nunchi_core::config::Config;
use nunchi_providers::dots::{Dots, Keys, Settings};
use nunchi_providers::keychain::{Keychain, SecretStore};
use rustix::fs::{Access, access};
use rustix::io::{FdFlags, fcntl_setfd};

use crate::launchd::{Instance, Job};

mod rotate;

const AGENT: &str = "dots";

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Run dots-bridge in the foreground
    Serve {
        /// Run as a launchd job: adopt its socket and log to a file
        #[arg(long, hide = true)]
        launchd: bool,
    },
    /// Revoke all OAuth grants and subscriptions in the local bridge database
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
    let python = &settings.python;
    ensure!(
        python.is_file() && access(python, Access::EXEC_OK).is_ok(),
        "{} is not an executable file; install dots-bridge first (docs/providers/dots.md section 3)",
        python.display()
    );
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
            // Before the keys: reading them spawns `security`, which must not inherit it.
            let adopted = launchd
                .then(|| crate::launchd::listener(settings.port))
                .transpose()?;
            serve(home, &settings, &*store, adopted)
        }
        Command::Revoke => {
            prepare(home, &settings)?;
            rotate::refuse_damaged(&settings)?;
            let keys = Keys::load_or_create(&*store, home, &settings)?;
            execute(launcher(&settings, &keys, Action::Revoke)?)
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
        "dots-bridge is already running for this home, or a key rotation is in progress",
    )?;
    let keys = Keys::load_or_create(store, home, settings)?;
    let mut bridge = launcher(settings, &keys, Action::Serve)?;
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
    // Nothing is spawned from here on, so only the bridge inherits the lock and the socket.
    fcntl_setfd(&lock, FdFlags::empty())?;
    if let Some(socket) = &adopted {
        fcntl_setfd(socket, FdFlags::empty())?;
    }
    execute(bridge)
}

fn prepare(home: &Path, settings: &Settings) -> anyhow::Result<()> {
    nunchi_core::prepare_home(home)?;
    let root = home.join("dots");
    ensure!(!root.is_symlink(), "dots directory must not be a symlink");
    nunchi_core::prepare_home(&root)?;
    if settings.directory != root {
        ensure!(
            !settings.directory.is_symlink(),
            "test directory must not be a symlink"
        );
        nunchi_core::prepare_home(&settings.directory)?;
    }
    ensure!(
        !settings.directory.join("data").is_symlink()
            && !settings.directory.join("data/bridge.sqlite3").is_symlink(),
        "dots database and its directory must not be symlinks"
    );
    Ok(())
}

fn isolated_command(settings: &Settings, keys: &Keys) -> std::process::Command {
    let mut bridge = std::process::Command::new(&settings.python);
    bridge
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &settings.directory);
    keys.configure(&mut bridge);
    bridge
}

enum Action {
    Serve,
    Revoke,
}

fn execute(mut bridge: std::process::Command) -> anyhow::Result<()> {
    // Keep the bridge's stdout, signals and exit status intact.
    Err(bridge.exec()).context("starting dots-bridge")
}

fn launcher(
    settings: &Settings,
    keys: &Keys,
    action: Action,
) -> anyhow::Result<std::process::Command> {
    let dir = &settings.directory;
    let config = write_private(dir, "bridge.toml", &settings.bridge_config())?;
    let mut bridge = isolated_command(settings, keys);
    bridge.arg("-I");
    match action {
        Action::Revoke => {
            bridge
                .args(["-m", "dots_bridge", "--config"])
                .arg(config)
                .arg("revoke");
        }
        Action::Serve => {
            let script = write_private(dir, "serve.py", include_str!("dots/serve.py"))?;
            bridge
                .arg(script)
                .arg("--config")
                .arg(config)
                .arg("--socket")
                .arg(&settings.socket);
        }
    }
    Ok(bridge)
}

fn write_private(dir: &Path, name: &str, contents: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join(name);
    super::write_private(&path, contents)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_providers::keychain::MemoryStore;
    use std::os::unix::fs::PermissionsExt;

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
        let cmd = launcher(&s, &keys, Action::Serve).unwrap();
        assert_eq!(cmd.get_program(), dir.join("venv/bin/python").as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                std::ffi::OsStr::new("-I"),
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
        let cmd = launcher(&s, &keys, Action::Revoke).unwrap();
        let config = s.directory.join("bridge.toml");
        assert_eq!(cmd.get_program(), s.python.as_os_str());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                OsStr::new("-I"),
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
    mod launchd;
    mod owner_key;
    mod revoke;
}
