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
    )?;
    nunchi_core::prepare_home(home)?;
    let dir = home.join("dots");
    ensure!(!dir.is_symlink(), "dots directory must not be a symlink");
    nunchi_core::prepare_home(&dir)?;
    let keys = Keys::load_or_create(&Keychain, home, &settings)?;
    match command {
        Command::OwnerKey => {
            writeln!(std::io::stdout().lock(), "{}", keys.owner())?;
            Ok(())
        }
        Command::Serve => {
            let path = write_config(&dir, &settings)?;
            let program = settings
                .bridge_command
                .unwrap_or_else(|| dir.join("venv/bin/dots-bridge"));
            let mut bridge = std::process::Command::new(program);
            bridge.arg("serve").arg("--config").arg(path);
            keys.configure(&mut bridge);
            // Replace this foreground process: signals go directly to the bridge
            // and the invoking shell sees its exact exit status.
            Err(bridge.exec()).context("starting dots-bridge")
        }
    }
}

fn write_config(dir: &Path, settings: &Settings) -> anyhow::Result<PathBuf> {
    let path = dir.join("bridge.toml");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(settings.bridge_config().as_bytes())?;
    file.persist(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_existing_config_with_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::parse("[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\nredirect_uri=''").unwrap();
        let settings = Settings::parse(&config.agents["dots"]).unwrap();
        std::fs::write(dir.path().join("bridge.toml"), "old").unwrap();
        let path = write_config(dir.path(), &settings).unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            settings.bridge_config()
        );
    }
}
