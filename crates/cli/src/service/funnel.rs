//! Searches `tailscale funnel status --json` for the jobs' ports. The answer is not understood,
//! so that no change of its shape can hide a forward.

use std::collections::BTreeSet;

use anyhow::{Context, ensure};
use serde_json::{Map, Value};

use super::{Service, plist};
use crate::launchd::Job;
use crate::terminal_text;

impl Service<'_> {
    /// Refuses while any value of Tailscale's answer mentions an installed job's port, which any
    /// process could take once the job is gone. `Some` says what could not be checked.
    pub(super) fn funnel_check(&self) -> anyhow::Result<Option<String>> {
        let mut ports = BTreeSet::new();
        let mut portless = Vec::new();
        for job in self.present()?.iter().filter(|&job| *job != Job::Daemon) {
            match self.installed_plist(job)?.as_deref().and_then(plist::port) {
                Some(port) => _ = ports.insert(port),
                None => portless.push(self.label(job)),
            }
        }
        let mut unchecked = Vec::new();
        if !portless.is_empty() {
            unchecked.push(format!("the port of {} is not known", portless.join(", ")));
        }
        if !ports.is_empty() {
            let answer = self.host.funnel_status().and_then(|json| {
                serde_json::from_slice::<Map<_, _>>(&json).context("unknown answer")
            });
            match answer {
                Ok(answer) => {
                    let mut found = Vec::new();
                    search(&Value::Object(answer), &ports, "", &mut found);
                    ensure!(
                        found.is_empty(),
                        "Tailscale still forwards to a port of these services, or may: {}. Close \
                         it with `tailscale funnel reset` (which closes every other path too), \
                         then run this again",
                        terminal_text(&found.join(", "))
                    );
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

/// Collects every value under `value` that mentions one of `ports`, after the keys leading to it.
fn search(value: &Value, ports: &BTreeSet<u16>, at: &str, found: &mut Vec<String>) {
    let text = match value {
        Value::Object(fields) => {
            return fields
                .iter()
                .for_each(|(k, v)| search(v, ports, &format!("{at} > {k}"), found));
        }
        Value::Array(items) => return items.iter().for_each(|v| search(v, ports, at, found)),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Null | Value::Bool(_) => return,
    };
    if ports.iter().any(|&port| mentions(&text, port)) {
        found.push(format!("{}: {text}", at.trim_start_matches(" > ")));
    }
}

/// Whether `text` holds `port` as a whole number, or is a URL that leaves it out as its
/// scheme's own.
fn mentions(text: &str, port: u16) -> bool {
    let mut numbers = text.split(|c: char| !c.is_ascii_digit());
    let left_out = text.split_once("://").is_some_and(|(scheme, rest)| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        matches!(
            (port, scheme.split('+').next()),
            (80, Some("http")) | (443, Some("https"))
        ) && host
            .rsplit_once(':')
            .is_none_or(|(_, given)| given.parse::<u16>().is_err())
    });
    left_out || numbers.any(|number| number.parse() == Ok(port))
}
