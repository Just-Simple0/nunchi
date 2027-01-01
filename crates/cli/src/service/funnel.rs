//! Reads `tailscale funnel status --json`: Tailscale's `ipn.ServeConfig`. It is read piece by piece, so
//! that what is not understood is reported and does not hide a public path that is.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use anyhow::{Context, ensure};
use serde_json::Value;

use super::{Service, plist};
use crate::launchd::Job;
use crate::terminal_text;

impl Service<'_> {
    /// Refuses while Funnel still forwards a public path to an installed job's port, which any
    /// process could take once the job is gone. `Some` says what could not be checked.
    pub(super) fn funnel_check(&self) -> anyhow::Result<Option<String>> {
        let mut ports = BTreeSet::new();
        let mut portless = Vec::new();
        for job in self.present()? {
            if job == Job::Daemon {
                continue;
            }
            match self.installed_plist(&job)?.as_deref().and_then(plist::port) {
                Some(port) => {
                    ports.insert(port);
                }
                None => portless.push(self.label(&job)),
            }
        }
        let mut unchecked = Vec::new();
        if !portless.is_empty() {
            unchecked.push(format!("the port of {} is not known", portless.join(", ")));
        }
        if !ports.is_empty() {
            let answer = self.host.funnel_status();
            match answer.and_then(|json| public_paths(&json, &ports)) {
                Ok(paths) => {
                    ensure!(
                        paths.here.is_empty(),
                        "Tailscale Funnel still forwards to a port of these services; close these \
                         paths first, then run this again: {}",
                        terminal_text(&join(&paths.here))
                    );
                    let doubts = paths.doubts.iter();
                    unchecked
                        .extend(doubts.map(|(what, found)| format!("{what}: {}", join(found))));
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

fn join(paths: &BTreeSet<String>) -> String {
    paths
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The public paths that lead to one of the jobs' ports, and what leaves that in doubt.
#[derive(Default)]
struct Paths {
    here: BTreeSet<String>,
    doubts: BTreeMap<&'static str, BTreeSet<String>>,
}

impl Paths {
    fn doubt(&mut self, what: &'static str, found: String) {
        self.doubts.entry(what).or_default().insert(found);
    }
}

/// What could be recognised in the answer, and where something could not.
#[derive(Default)]
struct Answer<'a> {
    public: BTreeSet<&'a str>,
    /// Hosts whose `AllowFunnel` value is not a boolean.
    unsaid: BTreeSet<&'a str>,
    /// Host, mount and target.
    web: Vec<(&'a str, &'a str, &'a str)>,
    /// Listening port and target.
    tcp: Vec<(&'a str, &'a str)>,
    unknown: BTreeSet<String>,
}

impl<'a> Answer<'a> {
    /// Reads the value found at the field names `at`.
    fn read(&mut self, at: &mut Vec<&'a str>, value: &'a Value) {
        if let Value::Object(fields) = value
            && !fields.is_empty()
        {
            for (name, value) in fields {
                at.push(name);
                self.read(at, value);
                at.pop();
            }
            return;
        }
        // Each session of `tailscale funnel` without `--bg` holds a configuration of its own.
        let mut field = at.as_slice();
        while let ["Foreground", _, rest @ ..] = field {
            field = rest;
        }
        match (field, value) {
            (["Web", host, "Handlers", mount, "Proxy"], Value::String(to)) => {
                self.web.push((host, mount, to));
            }
            (["TCP", listen, "TCPForward"], Value::String(to)) if listen.parse::<u16>().is_ok() => {
                self.tcp.push((listen, to));
            }
            (["AllowFunnel", host], Value::Bool(allowed)) => {
                if *allowed {
                    self.public.insert(host);
                }
            }
            (["Web", _, "Handlers", _, "Path" | "Text" | "Redirect"], Value::String(_))
            | (["Web", _, "Handlers", _, "AcceptAppCaps"], Value::Array(_))
            | (["TCP", _, "HTTPS" | "HTTP"], Value::Bool(_))
            | (["TCP", _, "TerminateTLS"], Value::String(_))
            | (["TCP", _, "ProxyProtocol"], Value::Number(_))
            // Funnel cannot publish a service.
            | (["Services", ..], _)
            // Empty where an object belongs.
            | (
                []
                | ["TCP" | "Web" | "AllowFunnel" | "Foreground"]
                | ["TCP" | "Web", _]
                | ["Web", _, "Handlers"]
                | ["Web", _, "Handlers", _],
                Value::Object(_),
            ) => {}
            _ => {
                if let ["AllowFunnel", host, ..] = field {
                    self.unsaid.insert(host);
                }
                self.unknown.insert(at.join("."));
            }
        }
    }

    /// Records the path to `to` if it is, or may be, public and may reach one of `ports`.
    fn judge(&self, paths: &mut Paths, host: &str, to: &str, path: String, ports: &BTreeSet<u16>) {
        let public = self.public.contains(host);
        if !public && !self.unsaid.contains(host) {
            return;
        }
        let what = match target(to) {
            Target::Portless => return,
            Target::Here(port) | Target::Elsewhere(port) if !ports.contains(&port) => return,
            _ if !public => "Tailscale did not say whether these paths are public",
            Target::Here(_) => {
                paths.here.insert(path);
                return;
            }
            Target::Elsewhere(_) => "these paths may lead to this Mac",
            Target::Unreadable => "the targets of these paths could not be read",
        };
        paths.doubt(what, path);
    }
}

/// The public paths that Funnel forwards to one of `ports`.
fn public_paths(json: &[u8], ports: &BTreeSet<u16>) -> anyhow::Result<Paths> {
    let root: Value = serde_json::from_slice(json).context("unknown answer")?;
    ensure!(root.is_object(), "unknown answer");
    let mut answer = Answer::default();
    answer.read(&mut Vec::new(), &root);
    let mut paths = Paths::default();
    for &(host, mount, to) in &answer.web {
        let path = format!("https://{host}{mount} -> {to}");
        answer.judge(&mut paths, host, to, path, ports);
    }
    for &(listen, to) in &answer.tcp {
        let suffix = format!(":{listen}");
        let hosts = answer.public.union(&answer.unsaid);
        for host in hosts.filter(|host| host.ends_with(&suffix)) {
            answer.judge(&mut paths, host, to, format!("tcp://{host} -> {to}"), ports);
        }
    }
    for at in answer.unknown {
        paths.doubt("these parts of the answer were not understood", at);
    }
    Ok(paths)
}

/// Where a forwarding target leads.
enum Target {
    Here(u16),
    Elsewhere(u16),
    /// A Unix socket or no target at all.
    Portless,
    Unreadable,
}

/// Reads a forwarding target: a URL, `host:port` or a bare port.
fn target(target: &str) -> Target {
    if target.is_empty() || target.starts_with("unix:") {
        return Target::Portless;
    }
    let (scheme, address) = match target.split_once("://") {
        Some((scheme, address)) => (Some(scheme), address),
        None => (None, target),
    };
    let address = address.split(['/', '?', '#']).next().unwrap_or_default();
    if let Ok(port) = address.parse() {
        return Target::Here(port);
    }
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (address, None),
    };
    let port = match (port, scheme) {
        (Some(port), _) => port.parse().ok(),
        (None, Some("http")) => Some(80),
        (None, Some("https" | "https+insecure")) => Some(443),
        (None, _) => None,
    };
    match port {
        _ if host.is_empty() || host.starts_with('[') != host.ends_with(']') => Target::Unreadable,
        Some(port) if is_this_mac(host) => Target::Here(port),
        Some(port) => Target::Elsewhere(port),
        None => Target::Unreadable,
    }
}

fn is_this_mac(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    // `to_canonical` turns an IPv4-mapped address into the IPv4 one.
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| {
            let ip = ip.to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        })
}
