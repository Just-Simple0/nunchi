use std::ffi::OsStr;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use nunchi_core::ipc::Client;
use tokio::runtime::Handle;

/// `launchctl print` for a label that is not loaded.
const NOT_LOADED: i32 = 113;
/// `launchctl bootout` while the job is still shutting down.
const IN_PROGRESS: i32 = 36;
const POLL: Duration = Duration::from_millis(500);
/// Must outlast the five seconds `serve` may spend reading its token.
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const TAILSCALE_APP: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
const TAILSCALE_LIMIT: Duration = Duration::from_secs(10);

/// How to ask a job whether it is working.
#[derive(Clone, Debug)]
pub(super) enum Probe {
    Ipc(PathBuf),
    Inbox(u16),
    Bridge(u16),
}

/// The parts of the Mac that `nunchi service` acts on.
pub(super) trait Host {
    fn loaded(&self, label: &str) -> anyhow::Result<bool>;
    /// Whether the user turned the job off, which `bootstrap` must not override.
    fn disabled(&self, label: &str) -> anyhow::Result<bool>;
    fn bootstrap(&self, plist: &Path) -> anyhow::Result<()>;
    /// Starts unloading a job; it is gone once `loaded` says so.
    fn bootout(&self, label: &str) -> anyhow::Result<()>;
    /// Sends SIGTERM and leaves the job loaded, so launchd keeps its socket and restarts it.
    fn terminate(&self, label: &str) -> anyhow::Result<()>;
    /// Whether a process listens on the port. Closed connections left on it do not count: they
    /// can make a bind here fail, but launchd takes the port anyway.
    fn port_in_use(&self, port: u16) -> bool;
    fn answers(&self, probe: &Probe) -> bool;
    /// What `tailscale funnel status --json` prints. Reading it changes nothing.
    fn funnel_status(&self) -> anyhow::Result<Vec<u8>>;
    /// Repeats `check` until it is true or `limit` has passed.
    fn wait(
        &self,
        limit: Duration,
        check: &mut dyn FnMut() -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool>;
}

pub(super) struct Mac;

fn domain() -> String {
    format!("gui/{}", rustix::process::getuid().as_raw())
}

fn target(label: &str) -> String {
    format!("{}/{label}", domain())
}

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn launchctl(args: &[&str]) -> anyhow::Result<Outcome> {
    let output = Command::new("/bin/launchctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running /bin/launchctl")?;
    Ok(Outcome {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    })
}

impl Outcome {
    fn success(self, action: &str) -> anyhow::Result<()> {
        if self.code != Some(0) {
            bail!(
                "launchctl {action} failed with {:?}: {}",
                self.code,
                self.stderr
            );
        }
        Ok(())
    }
}

impl Host for Mac {
    fn loaded(&self, label: &str) -> anyhow::Result<bool> {
        let outcome = launchctl(&["print", &target(label)])?;
        match outcome.code {
            Some(NOT_LOADED) => Ok(false),
            _ => outcome.success("print").map(|()| true),
        }
    }

    fn disabled(&self, label: &str) -> anyhow::Result<bool> {
        let outcome = launchctl(&["print-disabled", &domain()])?;
        let entry = format!("\"{label}\" => ");
        // Only for a clearer message: `bootstrap` refuses a disabled job by itself.
        let disabled = outcome.stdout.lines().any(|line| {
            line.trim()
                .strip_prefix(&entry)
                .is_some_and(|state| state == "disabled" || state == "true")
        });
        outcome.success("print-disabled").map(|()| disabled)
    }

    fn bootstrap(&self, plist: &Path) -> anyhow::Result<()> {
        let plist = plist.to_str().context("not a UTF-8 path")?;
        launchctl(&["bootstrap", &domain(), plist])?.success("bootstrap")
    }

    fn bootout(&self, label: &str) -> anyhow::Result<()> {
        let outcome = launchctl(&["bootout", &target(label)])?;
        match outcome.code {
            Some(IN_PROGRESS) => Ok(()),
            _ => outcome.success("bootout"),
        }
    }

    fn terminate(&self, label: &str) -> anyhow::Result<()> {
        launchctl(&["kill", "SIGTERM", &target(label)])?.success("kill")
    }

    fn port_in_use(&self, port: u16) -> bool {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        // Only a refusal proves that nothing listens; a timeout may be a listener that is busy.
        !TcpStream::connect_timeout(&address, PROBE_TIMEOUT)
            .is_err_and(|err| err.kind() == std::io::ErrorKind::ConnectionRefused)
    }

    fn answers(&self, probe: &Probe) -> bool {
        match probe {
            Probe::Ipc(socket) => {
                let client = Client::new(socket.clone());
                Handle::current()
                    .block_on(async { tokio::time::timeout(PROBE_TIMEOUT, client.agents()).await })
                    .is_ok_and(|reply| reply.is_ok())
            }
            // A working inbox refuses a request without a token: 401, or 429 once too many
            // strangers have tried.
            Probe::Inbox(port) => status(*port, "/")
                .is_ok_and(|status| matches!(&status, b"HTTP/1.1 401" | b"HTTP/1.1 429")),
            // dots-bridge answers this without credentials, once its database and worker started.
            Probe::Bridge(port) => {
                status(*port, "/health").is_ok_and(|status| &status == b"HTTP/1.1 200")
            }
        }
    }

    fn funnel_status(&self) -> anyhow::Result<Vec<u8>> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program = tailscale(&path).context("Tailscale was not found")?;
        let mut command = tokio::process::Command::new(program);
        command
            .args(["funnel", "status", "--json"])
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let output = Handle::current()
            .block_on(async { tokio::time::timeout(TAILSCALE_LIMIT, command.output()).await })
            .context("tailscale did not answer in time")?
            .context("running tailscale")?;
        ensure!(
            output.status.success(),
            "tailscale failed with {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(output.stdout)
    }

    fn wait(
        &self,
        limit: Duration,
        check: &mut dyn FnMut() -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        let start = Instant::now();
        while !check()? {
            if start.elapsed() >= limit {
                return Ok(false);
            }
            std::thread::sleep(POLL);
        }
        Ok(true)
    }
}

/// The first `tailscale` in an absolute entry of PATH, else the one inside the app.
pub(super) fn tailscale(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("tailscale"))
        .chain([PathBuf::from(TAILSCALE_APP)])
        .find(|program| {
            program
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// The start of the status line for a request without credentials.
fn status(port: u16, path: &str) -> std::io::Result<[u8; 12]> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, PROBE_TIMEOUT)?;
    stream.set_read_timeout(Some(PROBE_TIMEOUT))?;
    stream.set_write_timeout(Some(PROBE_TIMEOUT))?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    let mut status = [0; 12];
    stream.read_exact(&mut status)?;
    Ok(status)
}

#[cfg(test)]
pub(crate) fn inbox_answers(port: u16) -> bool {
    Mac.answers(&Probe::Inbox(port))
}

#[cfg(test)]
pub(crate) fn bridge_answers(port: u16) -> bool {
    Mac.answers(&Probe::Bridge(port))
}
