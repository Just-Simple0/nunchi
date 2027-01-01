//! Searches the text `tailscale funnel status --json` prints for the jobs' ports, without reading
//! it: a line holding a port as a whole number refuses the uninstall.

use std::collections::BTreeSet;

use anyhow::ensure;
use serde_json::{Map, Value};

use super::{Service, plist};
use crate::launchd::Job;
use crate::terminal_text;

const SHOWN_LINES: usize = 5;
const SHOWN_CHARS: usize = 120;

impl Service<'_> {
    /// Refuses while Tailscale's answer holds an installed job's port, which any process could
    /// take once the job is gone. `Some` says what could not be checked.
    pub(super) fn funnel_check(&self, jobs: &BTreeSet<Job>) -> anyhow::Result<Option<String>> {
        let mut ports = BTreeSet::new();
        let mut unsearchable = Vec::new();
        for job in jobs.iter().filter(|&job| *job != Job::Daemon) {
            match self.installed_plist(job)?.as_deref().and_then(plist::port) {
                // A target may leave these out, so not finding them proves nothing.
                Some(80 | 443) | None => unsearchable.push(self.label(job)),
                Some(port) => _ = ports.insert(port),
            }
        }
        let mut unchecked = Vec::new();
        if !unsearchable.is_empty() {
            unchecked.push(format!(
                "the port of {} is not known, or is 80 or 443",
                unsearchable.join(", ")
            ));
        }
        if !ports.is_empty() {
            match self.host.funnel_status() {
                Ok(answer) => {
                    let found = lines_with(&String::from_utf8_lossy(&answer), &ports);
                    ensure!(
                        found.is_empty(),
                        "Tailscale still forwards to a port of these services, or may. Lines of \
                         `tailscale funnel status --json` that hold one: {}. Close it with \
                         `tailscale funnel reset` (which closes every other path too), then run \
                         this again",
                        terminal_text(&found)
                    );
                    let object = std::str::from_utf8(&answer)
                        .is_ok_and(|text| serde_json::from_str::<Map<_, Value>>(text).is_ok());
                    if !object {
                        unchecked.push("unknown answer".into());
                    }
                }
                Err(err) => unchecked.push(format!("{err:#}")),
            }
        }
        Ok((!unchecked.is_empty()).then(|| {
            terminal_text(&format!(
                "could not check Tailscale Funnel: {}",
                unchecked.join("; ")
            ))
        }))
    }
}

/// The trimmed lines of `text` that hold one of `ports` as a whole number, cut to a readable
/// length; empty if none does.
fn lines_with(text: &str, ports: &BTreeSet<u16>) -> String {
    let mut lines = text.lines().filter(|line| {
        line.split(|c: char| !c.is_ascii_digit())
            .any(|number| number.parse().is_ok_and(|port: u16| ports.contains(&port)))
    });
    let shown: Vec<String> = lines
        .by_ref()
        .take(SHOWN_LINES)
        .map(|line| line.trim().chars().take(SHOWN_CHARS).collect())
        .collect();
    match lines.count() {
        0 => shown.join(" | "),
        more => format!("{} (and {more} more)", shown.join(" | ")),
    }
}
