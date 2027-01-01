//! What a process does differently when launchd runs it (`--launchd`): it adopts the listening
//! socket launchd holds, logs to its own file and records that this instance is ready.

mod log;
mod socket;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nunchi_providers::Server;

pub(crate) use log::{Log, refusal as log_refusal};
pub(crate) use socket::listener;

/// Name of the socket entry in the plist, as `launch_activate_socket` looks it up.
pub(crate) const SOCKET_NAME: &str = "http";

/// One process launchd keeps running for a home.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Job {
    Daemon,
    Inbox(String),
    Bridge(String),
}

impl Job {
    /// The job that runs the agent's server, if it has one.
    pub fn serving(agent: &str) -> Option<Self> {
        nunchi_providers::server(agent).map(|server| match server {
            Server::Inbox => Self::Inbox(agent.to_owned()),
            Server::Bridge => Self::Bridge(agent.to_owned()),
        })
    }

    fn name(&self) -> String {
        match self {
            Self::Daemon => "daemon".into(),
            Self::Inbox(agent) => format!("inbox-{agent}"),
            Self::Bridge(agent) => format!("bridge-{agent}"),
        }
    }

    /// The arguments that make the nunchi binary run as this job.
    pub fn arguments(&self) -> Vec<&str> {
        match self {
            Self::Daemon => vec!["daemon", "--launchd"],
            Self::Inbox(agent) => vec!["inbox", "serve", agent, "--launchd"],
            Self::Bridge(agent) => vec![agent, "serve", "--launchd"],
        }
    }

    pub fn log_path(&self, home: &Path) -> PathBuf {
        home.join("logs").join(format!("{}.log", self.name()))
    }

    pub fn instance_path(&self, home: &Path) -> PathBuf {
        home.join("run").join(self.name())
    }
}

/// Identifies one run of a job, so `nunchi service` can tell a restarted process from the one
/// it replaced without parsing `launchctl` output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Instance {
    pub pid: i32,
    started: String,
}

impl Instance {
    /// Records this process. Call it only once the process holds its socket: launchd runs one
    /// process per job, so from then on every answer on that socket is this process's.
    pub fn record(job: &Job, home: &Path) -> anyhow::Result<()> {
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = job.instance_path(home);
        let dir = home.join("run");
        nunchi_core::prepare_home(&dir)?;
        crate::write_private(&path, &format!("{} {started}", std::process::id()))
    }

    /// Forgets the last run of the job, which may have held a socket this run does not get.
    pub fn remove(job: &Job, home: &Path) -> anyhow::Result<()> {
        crate::remove_if_present(&job.instance_path(home))
    }

    pub fn read(job: &Job, home: &Path) -> anyhow::Result<Option<Self>> {
        let text = match std::fs::read_to_string(job.instance_path(home)) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        Ok(text.split_once(' ').and_then(|(pid, started)| {
            Some(Self {
                pid: pid.parse().ok()?,
                started: started.to_owned(),
            })
        }))
    }
}
