use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};
use nunchi_providers::dots::{Keys, Settings};
use rustix::fs::{Access, Mode, OFlags, access, fchmod, mkdir, open};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const PROFILE: &str = r##"
(version 1)
(allow default)
(deny file-write* process-exec job-creation lsopen appleevent-send)
(deny file-read* (subpath (param "ROOT")))
(define (exact key) (literal (param key)))
(allow file-read-metadata (exact "ROOT") (exact "DOTS"))
(allow file-read* (subpath (param "VENV")))
(if (param "BRIDGE") (begin
  (allow file-read* (subpath (param "BRIDGE")))
  (allow file-write* (require-all (subpath (param "DATA")) (require-not (exact "DATA"))))))
(if (param "SOCKET") (begin
  (allow file-read-metadata (exact "PARENT") (exact "LOCK") (exact "SOCKET"))
  (allow file-write-create file-write-unlink file-write-mode
         (require-all (exact "SOCKET") (vnode-type SOCKET) (require-not (exact "DAEMON"))))))
(if (param "LOG") (allow file-read* file-write* (exact "LOG") (exact "ROTATED")))
(allow process-exec (exact "PY") (exact "REAL") (exact "APP"))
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
    refuse_links(home, settings)?;
    nunchi_core::prepare_home(home)?;
    let root = home.join("dots");
    nunchi_core::prepare_home(&root)?;
    if settings.directory != root {
        nunchi_core::prepare_home(&settings.directory)?;
    }
    Ok(())
}

fn refuse_links(home: &Path, settings: &Settings) -> anyhow::Result<()> {
    ensure!(
        !home.join("dots").is_symlink(),
        "dots directory must not be a symlink"
    );
    ensure!(
        !settings.directory.is_symlink(),
        "test directory must not be a symlink"
    );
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

/// Changes nothing and reads no key. The checks that run no program come first.
pub(super) fn require_runtime(home: &Path, settings: &Settings) -> anyhow::Result<()> {
    refuse_links(home, settings)?;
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
    super::versions::check(sandbox(home, settings, None)?)
}

pub(super) fn isolated_command(
    settings: &Settings,
    keys: &Keys,
    action: &Action<'_>,
) -> anyhow::Result<Command> {
    let home = match action {
        Action::Serve(home) | Action::Launchd(home) | Action::Revoke(home) => home,
    };
    let mut bridge = sandbox(home, settings, Some(action))?;
    let dir = settings.directory.canonicalize()?;
    let data = dir.join("data");
    match mkdir(&data, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => (),
        Err(err) => return Err(err).context("creating dots-bridge data directory"),
    }
    // Apply the mode to the directory we opened, never through a symlink.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory =
        open(&data, flags, Mode::empty()).context("opening dots-bridge data directory")?;
    fchmod(&directory, Mode::RWXU).context("securing dots-bridge data directory")?;
    keys.configure(&mut bridge);
    Ok(bridge)
}

fn sandbox(
    home: &Path,
    settings: &Settings,
    action: Option<&Action<'_>>,
) -> anyhow::Result<Command> {
    let python = Python::resolve(home, settings)?;
    let home = home.canonicalize()?;
    let dots = home.join("dots");
    let mut bridge = Command::new(SANDBOX);
    let mut param = |name: &str, path: &Path| {
        let mut parameter = OsString::from(name);
        parameter.push(path);
        bridge.arg("-D").arg(parameter);
    };
    param("ROOT=", &home);
    if action.is_some() {
        let dir = settings.directory.canonicalize()?;
        param("BRIDGE=", &dir);
        param("DATA=", &dir.join("data"));
    }
    param("DOTS=", &dots);
    param("VENV=", &dots.join("venv"));
    param("PY=", &python.configured);
    param("REAL=", &python.resolved);
    param("APP=", &python.application);
    param("DAEMON=", &nunchi_core::socket_path(&home));
    if matches!(action, Some(Action::Serve(_) | Action::Launchd(_))) {
        // Resolve the parent, never follow the final component of a stale socket.
        let parent = settings
            .socket
            .parent()
            .context("missing bridge socket directory")?
            .canonicalize()?;
        let socket = parent.join(settings.socket.file_name().context("missing socket name")?);
        param("PARENT=", &parent);
        param("LOCK=", &parent.join("bridge.lock"));
        param("SOCKET=", &socket);
    }
    if matches!(action, Some(Action::Launchd(_))) {
        let log = super::job().log_path(&home);
        param("LOG=", &log);
        param("ROTATED=", &log.with_extension("log.1"));
    }
    bridge
        .args(["-p", PROFILE])
        .arg(&settings.python)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &settings.directory);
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
