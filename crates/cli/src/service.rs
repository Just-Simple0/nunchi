//! `nunchi service`: run the daemon and the agents' servers as macOS LaunchAgents. launchd owns
//! each server's port, so no other process can take it while `serve` restarts.

mod funnel;
mod host;
mod install;
mod plist;

#[cfg(test)]
pub(crate) use host::{bridge_answers, inbox_answers};
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, ensure};
use nunchi_core::config::Config;
use nunchi_providers::keychain::{Keychain, SecretStore, account_home};

use crate::launchd::{Instance, Job, log_refusal};
use crate::{remove_if_present, terminal_text};
use host::{Host, Mac, Probe};

const DAEMON_LABEL: &str = "dev.nunchi.daemon";
const INBOX_LABEL: &str = "dev.nunchi.inbox.";
const BRIDGE_LABEL: &str = "dev.nunchi.bridge.";
/// Marks the labels of homes other than `~/.nunchi`.
const HOME_MARK: &str = ".home-";
/// ExitTimeOut (40), after which launchd kills the process.
const UNLOAD_LIMIT: Duration = Duration::from_secs(60);

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Install or update the daemon and the named agents' servers
    Install {
        /// Agents whose servers to run; name every one that is already installed
        agents: Vec<String>,
    },
    /// Show whether each installed job is loaded and answering
    Status,
    /// Stop and remove every job of this home (interactive only)
    Uninstall,
}

pub(super) fn run(command: Command, home: &Path) -> anyhow::Result<()> {
    ensure!(
        cfg!(target_os = "macos"),
        "unsupported: `nunchi service` needs macOS"
    );
    let user = std::env::var_os("HOME").map(PathBuf::from);
    let user = user
        .filter(|dir| dir.is_absolute())
        .context("HOME must be an absolute path")?;
    let service = Service::new(
        home,
        user.join("Library/LaunchAgents"),
        &Mac,
        Arc::new(Keychain),
    )?;
    execute(command, &service)
}

fn execute(command: Command, service: &Service) -> anyhow::Result<()> {
    match command {
        Command::Install { agents } => {
            println!("installing; a restart can take up to two and a half minutes");
            service.install(&agents, &std::env::current_exe()?)?;
            service.report()
        }
        Command::Status => service.report(),
        Command::Uninstall => {
            ensure!(
                std::io::stdin().is_terminal(),
                "`nunchi service uninstall` needs an interactive terminal to confirm; refusing"
            );
            confirm_uninstall(service, crate::confirm)
        }
    }
}

fn confirm_uninstall(
    service: &Service,
    confirm: impl FnOnce(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    let held = service.hold()?;
    let unchecked = service.funnel_check(&held.jobs)?;
    println!(
        "This stops the daemon and every agent server of {}.\n\
         Their ports become free for any process, so close their Funnel paths first \
         (check with `tailscale funnel status`).",
        terminal_text(&service.home.display().to_string())
    );
    let question = "Have you closed the Funnel paths of these services? Uninstall?";
    let question = match unchecked {
        Some(unchecked) => format!("{unchecked}\n{question}"),
        None => question.into(),
    };
    ensure!(confirm(&question)?, "not confirmed; nothing was removed");
    service.uninstall(held)?;
    println!("uninstalled; config, ledger, logs and Keychain items were kept");
    Ok(())
}

struct Service<'a> {
    /// Canonical, so an alias of the home finds the same jobs.
    home: PathBuf,
    /// Empty for `~/.nunchi`.
    suffix: String,
    agents_dir: PathBuf,
    host: &'a dyn Host,
    store: Arc<dyn SecretStore>,
}

impl<'a> Service<'a> {
    fn new(
        home: &Path,
        agents_dir: PathBuf,
        host: &'a dyn Host,
        store: Arc<dyn SecretStore>,
    ) -> anyhow::Result<Self> {
        let (home, account) =
            account_home(home).with_context(|| format!("reading {}", home.display()))?;
        let suffix = match account.strip_prefix('@') {
            Some(digest) => format!("{HOME_MARK}{}", &digest[..12]),
            None => String::new(),
        };
        Ok(Self {
            home,
            suffix,
            agents_dir,
            host,
            store,
        })
    }

    fn label(&self, job: &Job) -> String {
        match job {
            Job::Daemon => format!("{DAEMON_LABEL}{}", self.suffix),
            Job::Inbox(agent) => format!("{INBOX_LABEL}{agent}{}", self.suffix),
            Job::Bridge(agent) => format!("{BRIDGE_LABEL}{agent}{}", self.suffix),
        }
    }

    /// The job of this home that `label` names, if any.
    fn job(&self, label: &str) -> Option<Job> {
        let name = label.strip_suffix(self.suffix.as_str())?;
        if name == DAEMON_LABEL {
            return Some(Job::Daemon);
        }
        if name.contains(HOME_MARK) {
            return None;
        }
        let inbox = name.strip_prefix(INBOX_LABEL);
        inbox
            .map(|agent| Job::Inbox(agent.to_owned()))
            .or_else(|| Some(Job::Bridge(name.strip_prefix(BRIDGE_LABEL)?.to_owned())))
    }

    fn plist_path(&self, job: &Job) -> PathBuf {
        self.agents_dir.join(format!("{}.plist", self.label(job)))
    }

    fn binary(&self) -> PathBuf {
        self.home.join("bin/nunchi")
    }

    fn installed_plist(&self, job: &Job) -> anyhow::Result<Option<String>> {
        let path = self.plist_path(job);
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn is_there(&self, job: &Job) -> anyhow::Result<bool> {
        Ok(self.installed_plist(job)?.is_some() || self.host.loaded(&self.label(job))?)
    }

    /// Jobs of this home that have a plist or are loaded. Configured agents are checked too, so
    /// a job whose plist was deleted by hand is still found.
    fn present(&self) -> anyhow::Result<BTreeSet<Job>> {
        let mut candidates = BTreeSet::from([Job::Daemon]);
        if let Ok(config) = Config::load(&self.home) {
            let agents = config.agents.keys();
            candidates.extend(agents.filter_map(|agent| Job::serving(agent)));
        }
        match std::fs::read_dir(&self.agents_dir) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry?.file_name();
                    let label = name.to_str().and_then(|name| name.strip_suffix(".plist"));
                    candidates.extend(label.and_then(|label| self.job(label)));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        let mut present = BTreeSet::new();
        for job in candidates {
            if self.is_there(&job)? {
                present.insert(job);
            }
        }
        Ok(present)
    }

    /// Keeps a second install or uninstall of this home out until the guard is dropped.
    fn exclusive(&self) -> anyhow::Result<HomeLock> {
        let home = File::open(&self.home)?;
        home.try_lock()
            .context("another `nunchi service` command is running for this home")?;
        Ok(HomeLock(home))
    }

    /// Unloads a job and waits until launchd has let go of it.
    fn unload(&self, job: &Job) -> anyhow::Result<()> {
        let label = self.label(job);
        if !self.host.loaded(&label)? {
            return Ok(());
        }
        self.host.bootout(&label)?;
        let gone = self
            .host
            .wait(UNLOAD_LIMIT, &mut || Ok(!self.host.loaded(&label)?))?;
        ensure!(gone, "launchd has not let go of it");
        Ok(())
    }

    fn remove_files(&self, job: &Job) -> anyhow::Result<()> {
        Instance::remove(job, &self.home)?;
        remove_if_present(&self.plist_path(job))
    }

    fn remove_binary(&self) -> anyhow::Result<()> {
        remove_if_present(&self.binary())?;
        for dir in ["bin", "run"] {
            match std::fs::remove_dir(self.home.join(dir)) {
                Err(err)
                    if !matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                    ) =>
                {
                    return Err(err).with_context(|| format!("removing {dir}"));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn hold(&self) -> anyhow::Result<Held> {
        let lock = self.exclusive()?;
        Ok(Held {
            jobs: self.present()?,
            _lock: lock,
        })
    }

    /// Removes the jobs in `held` and no others.
    fn uninstall(&self, held: Held) -> anyhow::Result<()> {
        let mut left = BTreeMap::new();
        for job in held.jobs.iter().rev() {
            if let Err(err) = self.unload(job).and_then(|()| self.remove_files(job)) {
                left.insert(self.label(job), format!("{err:#}"));
            }
        }
        // The binary stays while anything of this home could still run it.
        // Neither the config nor a plist may name a removed job any more.
        for job in self.present()?.union(&held.jobs) {
            if self.is_there(job)? {
                left.entry(self.label(job))
                    .or_insert_with(|| "still there; left alone".into());
            }
        }
        let left: Vec<_> = left
            .iter()
            .map(|(label, why)| format!("{label}: {why}"))
            .collect();
        ensure!(
            left.is_empty(),
            "not everything was removed; run it again: {}",
            left.join("; ")
        );
        self.remove_binary()
    }

    fn report(&self) -> anyhow::Result<()> {
        ensure!(self.status()?, "a service is not healthy");
        Ok(())
    }

    /// Prints one line per job and returns whether all of them are healthy.
    fn status(&self) -> anyhow::Result<bool> {
        let mut jobs = self.present()?;
        if jobs.is_empty() {
            println!("no services are installed for this home");
            return Ok(true);
        }
        // The other jobs are no use without it, so report it even when it is missing.
        jobs.insert(Job::Daemon);
        let mut healthy = true;
        for job in jobs {
            let state = self.job_state(&job)?;
            let log = job.log_path(&self.home);
            let refused = self.log_problem(&job, &state)?;
            println!(
                "{}\tinstalled={} loaded={} answering={}{}\t{}{}",
                terminal_text(&self.label(&job)),
                state.installed,
                state.loaded,
                state.answering,
                if state.disabled { " disabled=true" } else { "" },
                terminal_text(&log.display().to_string()),
                refused.map_or_else(String::new, |why| format!(
                    "\tproblem: the log file {why}, so the job cannot write to it"
                ))
            );
            healthy &= state.installed && state.loaded && state.answering && refused.is_none();
        }
        Ok(healthy)
    }

    /// Why an installed or loaded job cannot write its log.
    fn log_problem(&self, job: &Job, state: &JobState) -> anyhow::Result<Option<&'static str>> {
        if !state.installed && !state.loaded {
            return Ok(None);
        }
        let log = job.log_path(&self.home);
        log_refusal(&log).with_context(|| format!("reading {}", log.display()))
    }

    /// How to ask the job whether it works; `None` for a server without a port.
    fn probe(&self, job: &Job, port: Option<u16>) -> Option<Probe> {
        match job {
            Job::Daemon => Some(Probe::Ipc(nunchi_core::socket_path(&self.home))),
            Job::Inbox(_) => port.map(Probe::Inbox),
            Job::Bridge(_) => port.map(Probe::Bridge),
        }
    }

    fn job_state(&self, job: &Job) -> anyhow::Result<JobState> {
        let label = self.label(job);
        let plist = self.installed_plist(job)?;
        // The installed port, not config.toml's: that is where launchd listens.
        let probe = self.probe(job, plist.as_deref().and_then(plist::port));
        // Without a record the job does not hold its socket, so any answer is another process's.
        let recorded = Instance::read(job, &self.home)?.is_some();
        Ok(JobState {
            installed: plist.is_some(),
            loaded: self.host.loaded(&label)?,
            answering: recorded && probe.is_some_and(|probe| self.host.answers(&probe)),
            disabled: self.host.disabled(&label)?,
        })
    }
}

/// The home's lock and the jobs found under it, so that an uninstall removes what it checked.
struct Held {
    jobs: BTreeSet<Job>,
    _lock: HomeLock,
}

/// Holds the home's flock. Closing the file is not enough: macOS posix_spawn copies descriptors
/// into a child until it execs, and the copy keeps the lock, so the guard unlocks explicitly.
struct HomeLock(File);

impl Drop for HomeLock {
    fn drop(&mut self) {
        if let Err(err) = self.0.unlock() {
            // `nunchi service` has no tracing subscriber.
            eprintln!("nunchi: releasing the service lock failed: {err}");
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct JobState {
    installed: bool,
    loaded: bool,
    answering: bool,
    disabled: bool,
}
