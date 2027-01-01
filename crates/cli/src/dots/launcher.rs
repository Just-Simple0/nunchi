use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};
use nunchi_providers::dots::{Keys, Settings};
use rustix::fs::{Access, access};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const PROFILE: &str = r##"
(version 1)
(allow default)
(deny file-write* process-exec job-creation lsopen appleevent-send)
(deny file-read* (subpath (param "ROOT")))
(allow file-read-metadata (literal (param "ROOT")) (literal (param "DOTS"))
       (literal (param "PARENT")) (literal (param "LOCK")) (literal (param "SOCKET")))
(allow file-read* (subpath (param "VENV")))
(allow file-write-create file-write-unlink file-write-mode
       (require-all (literal (param "SOCKET")) (vnode-type SOCKET)))
(allow file-read* file-write* (subpath (param "BRIDGE"))
       (literal (param "LOG")) (literal (param "ROTATED")))
(deny file-write* (subpath (param "VENV"))
      (literal (param "SCRIPT")) (literal (param "CONFIG"))
      (literal (param "PY")) (literal (param "REAL")) (literal (param "APP")))
(allow process-exec (literal (param "PY")) (literal (param "REAL")) (literal (param "APP")))
(deny file-write* (literal (param "DAEMON")))
(deny network-outbound (remote unix-socket (path-literal (param "DAEMON"))))
(deny mach-lookup
      (global-name-regex #"^com\.apple\.(SecurityServer|securityd|launchd|xpc\.launchd|lsd|appleeventsd|coreservices\.(launchservicesd|appleevents))"))
"##;

pub(super) enum Action<'a> {
    Serve(&'a Path),
    Launchd(&'a Path),
    Revoke(&'a Path),
}

pub(super) fn prepare(home: &Path, settings: &Settings) -> anyhow::Result<()> {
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

struct Python {
    configured: PathBuf,
    resolved: PathBuf,
    application: PathBuf,
}

impl Python {
    fn resolve(home: &Path, settings: &Settings) -> anyhow::Result<Self> {
        let python = &settings.python;
        let root = home.canonicalize()?;
        let venv = root.join("dots/venv");
        let configured = python
            .parent()
            .context("missing Python directory")?
            .canonicalize()?
            .join(python.file_name().context("missing Python filename")?);
        let resolved = python.canonicalize()?;
        // Framework builds exec the app bundle next to the version's bin directory.
        // Never run an interpreter outside the sandbox to discover that path.
        let application = match resolved.ancestors().nth(2) {
            Some(version) if version.parent().is_some_and(|p| p.ends_with("Versions")) => {
                let app = version.join("Resources/Python.app/Contents/MacOS/Python");
                if app.is_file() {
                    app.canonicalize()?
                } else {
                    resolved.clone()
                }
            }
            _ => resolved.clone(),
        };
        ensure!(
            (!python.starts_with(home) || python.starts_with(home.join("dots/venv")))
                && [&configured, &resolved, &application]
                    .iter()
                    .all(|p| !p.starts_with(&root) || p.starts_with(&venv)),
            "bridge_python inside the nunchi home must be in dots/venv; use dots/venv/bin/python or an external Python"
        );
        Ok(Self {
            configured,
            resolved,
            application,
        })
    }
}

pub(super) fn require_runtime(home: &Path, settings: &Settings) -> anyhow::Result<()> {
    ensure!(
        Path::new(SANDBOX).is_file() && access(SANDBOX, Access::EXEC_OK).is_ok(),
        "dots-bridge requires {SANDBOX}; refusing to run without the sandbox"
    );
    let python = &settings.python;
    ensure!(
        python.is_file() && access(python, Access::EXEC_OK).is_ok(),
        "starting dots-bridge: {} is not an executable file; install dots-bridge first (docs/providers/dots.md section 3)",
        python.display()
    );
    Python::resolve(home, settings)?;
    Ok(())
}

pub(super) fn isolated_command(
    settings: &Settings,
    keys: &Keys,
    action: &Action<'_>,
) -> anyhow::Result<Command> {
    let home = match action {
        Action::Serve(home) | Action::Launchd(home) | Action::Revoke(home) => home,
    };
    let python = Python::resolve(home, settings)?;
    let home = home.canonicalize()?;
    let dir = settings.directory.canonicalize()?;
    let dots = home.join("dots");
    // A stale socket may exist; resolve its parent, never follow the final component.
    let parent = match action {
        Action::Serve(_) | Action::Launchd(_) => settings
            .socket
            .parent()
            .context("missing bridge socket directory")?
            .canonicalize()?,
        Action::Revoke(_) => dir.clone(),
    };
    let socket = parent.join(settings.socket.file_name().context("missing socket name")?);
    // Without launchd both exceptions name an already allowed directory.
    let (log, rotated) = match action {
        Action::Launchd(_) => {
            let path = super::job().log_path(&home);
            (path.clone(), path.with_extension("log.1"))
        }
        Action::Serve(_) | Action::Revoke(_) => (dir.clone(), dir.clone()),
    };
    let mut bridge = Command::new(SANDBOX);
    for (name, path) in [
        ("ROOT=", &home),
        ("BRIDGE=", &dir),
        ("DOTS=", &dots),
        ("VENV=", &dots.join("venv")),
        ("PARENT=", &parent),
        ("LOCK=", &parent.join("bridge.lock")),
        ("SOCKET=", &socket),
        ("SCRIPT=", &dir.join("serve.py")),
        ("CONFIG=", &dir.join("bridge.toml")),
        ("PY=", &python.configured),
        ("REAL=", &python.resolved),
        ("APP=", &python.application),
        ("DAEMON=", &nunchi_core::socket_path(&home)),
        ("LOG=", &log),
        ("ROTATED=", &rotated),
    ] {
        let mut parameter = OsString::from(name);
        parameter.push(path);
        bridge.arg("-D").arg(parameter);
    }
    bridge
        .args(["-p", PROFILE])
        .arg(&settings.python)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &settings.directory);
    keys.configure(&mut bridge);
    Ok(bridge)
}

pub(super) fn launcher(
    settings: &Settings,
    keys: &Keys,
    action: Action<'_>,
) -> anyhow::Result<Command> {
    let mut bridge = isolated_command(settings, keys, &action)?;
    let config = settings.directory.join("bridge.toml");
    crate::write_private(&config, &settings.bridge_config())?;
    bridge.args(["-I", "-B"]);
    #[cfg(test)]
    super::tests::launchd::use_stand_in(&mut bridge);
    match action {
        Action::Revoke(_) => {
            bridge
                .args(["-m", "dots_bridge", "--config"])
                .arg(config)
                .arg("revoke");
        }
        Action::Serve(_) | Action::Launchd(_) => {
            let script = settings.directory.join("serve.py");
            crate::write_private(&script, include_str!("serve.py"))?;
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
