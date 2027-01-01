use std::collections::BTreeSet;
use std::fs::{File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use nunchi_core::Error;
use nunchi_core::config::Config;
use nunchi_core::ipc::{Client, daemon_lock_held};
use tokio::runtime::Handle;

use super::host::Probe;
use super::{Service, plist};
use crate::launchd::{Instance, Job};

/// ThrottleInterval (60) plus ExitTimeOut (40), and time to start and read the Keychain.
const RESTART_LIMIT: Duration = Duration::from_secs(150);

/// A job that passed validation, and what is already there of it.
struct Planned {
    job: Job,
    label: String,
    plist: String,
    probe: Probe,
    installed: bool,
    loaded: bool,
}

/// What this run added, to be undone if it fails.
#[derive(Default)]
struct Created {
    binary: bool,
    plists: Vec<Job>,
    loaded: Vec<Job>,
    /// Its bootstrap failed. If it is loaded all the same, someone else may have loaded it.
    refused: Option<Job>,
}

impl Service<'_> {
    pub(super) fn install(&self, agents: &[String], source: &Path) -> anyhow::Result<()> {
        let _lock = self.exclusive()?;
        let jobs = self.plan(agents)?;
        let mut created = Created::default();
        self.apply(&jobs, source, &mut created)
            .map_err(|err| self.roll_back(created, err))
    }

    /// Checks everything an install depends on without changing anything.
    fn plan(&self, agents: &[String]) -> anyhow::Result<Vec<Planned>> {
        let config = Config::load(&self.home)?;
        let mut jobs = BTreeSet::from([Job::Daemon]);
        for agent in agents {
            jobs.insert(Job::serving(agent).with_context(|| {
                format!("unsupported: agent `{agent}` has no server to run as a service")
            })?);
        }
        let mut ports = BTreeSet::new();
        let mut wanted = Vec::new();
        for job in jobs {
            let port = match &job {
                Job::Daemon => None,
                Job::Inbox(agent) => Some(crate::inbox::configured_port(agent, &config)?),
                Job::Bridge(agent) => Some(crate::dots::ready_port(agent, &config, &self.home)?),
            };
            if let Some(port) = port {
                ensure!(
                    ports.insert(port),
                    "{} uses port {port}, which another named agent already uses",
                    self.label(&job)
                );
            }
            wanted.push((job, port));
        }
        nunchi_providers::build(&config, &self.home)?;
        for job in self.present()? {
            ensure!(
                wanted.iter().any(|(named, _)| *named == job),
                "{} is installed but not named; name it too, or run `nunchi service uninstall` first",
                self.label(&job)
            );
        }
        let planned = wanted
            .into_iter()
            .map(|(job, port)| self.plan_job(job, port))
            .collect::<anyhow::Result<Vec<_>>>()?;
        // Only consult the Keychain after every job has passed its read-only checks.
        for plan in &planned {
            if let Job::Inbox(agent) = &plan.job {
                crate::inbox::require_token(agent, &self.home, self.store.clone())?;
            }
        }
        Ok(planned)
    }

    fn plan_job(&self, job: Job, port: Option<u16>) -> anyhow::Result<Planned> {
        let label = self.label(&job);
        let plist = plist::render(&job, &label, &self.binary(), &self.home, port)?;
        let current = self.installed_plist(&job)?;
        let loaded = self.host.loaded(&label)?;
        let installed = current.is_some();
        ensure!(
            current.map_or(!loaded, |current| current == plist),
            "{label} is installed with different settings, and changing them releases its port; \
             close its Funnel path, run `nunchi service uninstall`, then install again"
        );
        ensure!(
            !self.host.disabled(&label)?,
            "{label} is disabled on this Mac; allow it in System Settings > General > Login \
             Items, or run `launchctl enable` for it, then install again"
        );
        match port {
            None => self.refuse_foreign_daemon(loaded)?,
            Some(port) => ensure!(
                loaded || !self.host.port_in_use(port),
                "port {port} for {label} is in use; stop the process that holds it \
                 (a `serve` in a terminal?)"
            ),
        }
        let probe = self.probe(&job, port).context("the job has no port")?;
        Ok(Planned {
            job,
            label,
            plist,
            probe,
            installed,
            loaded,
        })
    }

    fn refuse_foreign_daemon(&self, loaded: bool) -> anyhow::Result<()> {
        let client = Client::new(nunchi_core::socket_path(&self.home));
        match Handle::current().block_on(client.daemon_pid()) {
            Ok(pid) => {
                let ours = Instance::read(&Job::Daemon, &self.home)?.map(|run| run.pid);
                ensure!(
                    loaded && pid.is_some() && pid == ours,
                    "a daemon that launchd does not manage is running for this home; stop it first"
                );
            }
            Err(Error::DaemonUnavailable(_)) => ensure!(
                !daemon_lock_held(&self.home)?,
                "a daemon is starting or stopping for this home; try again shortly"
            ),
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }

    fn apply(&self, jobs: &[Planned], source: &Path, created: &mut Created) -> anyhow::Result<()> {
        nunchi_core::prepare_home(&self.home)?;
        std::fs::create_dir_all(&self.agents_dir)?;
        created.binary = !self.binary().exists();
        self.replace_binary(source)?;
        // Read after the binary is in place and before anything restarts: a process that writes a
        // new record from here on was started later, or is about to receive SIGTERM below.
        let mut pending = Vec::new();
        for planned in jobs {
            pending.push((planned, Instance::read(&planned.job, &self.home)?));
        }
        let mut notes = String::new();
        for planned in jobs.iter().filter(|planned| planned.loaded) {
            // It fails when the job is between two runs; the next run is the new binary anyway.
            // Any other cause shows up as a job that does not restart.
            if let Err(err) = self.host.terminate(&planned.label) {
                notes.push_str(&format!("; {err:#}"));
            }
        }
        for planned in jobs.iter().filter(|planned| !planned.loaded) {
            let path = self.plist_path(&planned.job);
            if !planned.installed {
                created.plists.push(planned.job.clone());
                crate::write_private(&path, &planned.plist)?;
            }
            if let Err(err) = self.host.bootstrap(&path) {
                created.refused = Some(planned.job.clone());
                return Err(err.context(format!(
                    "loading {} (is nunchi allowed in System Settings > General > Login Items?)",
                    planned.label
                )));
            }
            created.loaded.push(planned.job.clone());
        }
        let ready = self.host.wait(RESTART_LIMIT, &mut || {
            let mut waiting = Vec::new();
            for (planned, before) in pending.drain(..) {
                let run = Instance::read(&planned.job, &self.home)?;
                if run.is_none() || run == before || !self.host.answers(&planned.probe) {
                    waiting.push((planned, before));
                }
            }
            pending = waiting;
            Ok(pending.is_empty())
        })?;
        if !ready {
            let logs: Vec<_> = pending
                .iter()
                .map(|(planned, _)| planned.job.log_path(&self.home).display().to_string())
                .collect();
            bail!(
                "timed out waiting for the new process; see {}{notes}",
                logs.join(", ")
            );
        }
        Ok(())
    }

    /// Swaps the file by rename: macOS kills a process whose signed executable is overwritten.
    pub(super) fn replace_binary(&self, source: &Path) -> anyhow::Result<()> {
        let path = self.binary();
        let dir = self.home.join("bin");
        ensure!(!dir.is_symlink(), "{} is a symlink", dir.display());
        nunchi_core::prepare_home(&dir)?;
        let mut from =
            File::open(source).with_context(|| format!("reading {}", source.display()))?;
        let mut to = tempfile::NamedTempFile::new_in(&dir)?;
        std::io::copy(&mut from, &mut to)?;
        to.as_file()
            .set_permissions(Permissions::from_mode(0o700))?;
        to.as_file().sync_all()?;
        to.persist(&path)?;
        Ok(())
    }

    /// Undoes what a failed install added and returns why it failed.
    fn roll_back(&self, created: Created, cause: anyhow::Error) -> anyhow::Error {
        let attempted = !created.loaded.is_empty() || created.refused.is_some();
        let mut notes = Vec::new();
        let mut stopped = Vec::new();
        // Jobs that are or may be loaded still need their files.
        let mut kept = BTreeSet::new();
        for job in created.loaded {
            match self.unload(&job) {
                Ok(()) => stopped.push(self.label(&job)),
                Err(err) => {
                    notes.push(format!(
                        "could not stop {} ({err:#}), so treat it as still loaded: check `nunchi \
                         service status`, then install again or uninstall",
                        self.label(&job)
                    ));
                    kept.insert(job);
                }
            }
        }
        if let Some(job) = created.refused {
            let label = self.label(&job);
            match self.host.loaded(&label) {
                Ok(false) => {}
                Ok(true) => {
                    notes.push(format!(
                        "{label} is loaded although loading it failed, so something else may have \
                         started it and it was left running: check `nunchi service status`, then \
                         install again or uninstall"
                    ));
                    kept.insert(job);
                }
                Err(err) => {
                    notes.push(format!("cleaning up: {err:#}"));
                    kept.insert(job);
                }
            }
        }
        for job in created.plists.iter().filter(|job| !kept.contains(job)) {
            if let Err(err) = self.remove_files(job) {
                notes.push(format!("cleaning up: {err:#}"));
            }
        }
        if created.binary
            && kept.is_empty()
            && let Err(err) = self.remove_binary()
        {
            notes.push(format!("cleaning up: {err:#}"));
        }
        if attempted {
            if !stopped.is_empty() {
                notes.push(format!("rolled back: stopped {}", stopped.join(", ")));
            } else if kept.is_empty() {
                notes.push("rolled back: this run had not started anything yet".to_owned());
            }
            notes.push(
                "any process can take the port of an agent that is not running, so check \
                 `tailscale funnel status` and close the Funnel paths to it"
                    .to_owned(),
            );
        }
        if notes.is_empty() {
            return cause;
        }
        cause.context(notes.join("; "))
    }
}
