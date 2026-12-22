use std::io::{IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use nunchi_core::config::Config;
use nunchi_providers::dots::{Keys, Settings};
use nunchi_providers::keychain::Keychain;

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Run dots-bridge in the foreground
    Serve,
    /// Display the OAuth consent key on a terminal only
    OwnerKey,
}

pub(super) fn run(command: Command, home: &Path) -> anyhow::Result<()> {
    if matches!(command, Command::OwnerKey) {
        ensure!(
            std::io::stdout().is_terminal(),
            "dots owner-key requires a TTY on stdout"
        );
    }
    let config = Config::load(home)?;
    let settings = Settings::parse(
        config
            .agents
            .get("dots")
            .context("missing [agents.dots] in config.toml")?,
        home,
    )?;
    prepare(home, &settings)?;
    let keys = Keys::load_or_create(&Keychain, home, &settings)?;
    match command {
        Command::OwnerKey => {
            writeln!(std::io::stdout().lock(), "{}", keys.owner())?;
            Ok(())
        }
        Command::Serve => {
            let mut bridge = launcher(&settings, &keys)?;
            // Replace this foreground process: signals go directly to the bridge
            // and the invoking shell sees its exact exit status.
            Err(bridge.exec()).context("starting dots-bridge")
        }
    }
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

fn launcher(settings: &Settings, keys: &Keys) -> anyhow::Result<std::process::Command> {
    let dir = &settings.directory;
    let config = write_private(dir, "bridge.toml", &settings.bridge_config())?;
    let script = write_private(dir, "serve.py", include_str!("dots/serve.py"))?;
    let mut bridge = std::process::Command::new(&settings.python);
    bridge
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", dir)
        .arg("-I")
        .arg(script)
        .arg("--config")
        .arg(config)
        .arg("--socket")
        .arg(&settings.socket);
    keys.configure(&mut bridge);
    Ok(bridge)
}

fn write_private(dir: &Path, name: &str, contents: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join(name);
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(contents.as_bytes())?;
    file.persist(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_providers::keychain::MemoryStore;

    fn settings(home: &Path) -> Settings {
        let config = Config::parse("[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\nredirect_uri=''").unwrap();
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
        let cmd = launcher(&s, &keys).unwrap();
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
}
