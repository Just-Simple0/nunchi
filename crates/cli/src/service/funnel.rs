//! Reads `tailscale funnel status --json`: Tailscale's `ipn.ServeConfig`. A field this does not
//! know makes the whole answer unreadable rather than risking a wrong "nothing is public".

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use anyhow::{Context, ensure};
use serde::Deserialize;
use serde::de::IgnoredAny;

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
                    if !paths.elsewhere.is_empty() {
                        unchecked.push(format!(
                            "these paths may lead to this Mac: {}",
                            join(&paths.elsewhere)
                        ));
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

fn join(paths: &BTreeSet<String>) -> String {
    paths
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default, rename = "TCP")]
    tcp: BTreeMap<u16, Tcp>,
    #[serde(default, rename = "Web")]
    web: BTreeMap<String, Web>,
    /// Funnel cannot publish a service, so its contents do not matter here.
    #[serde(default, rename = "Services")]
    _services: Option<IgnoredAny>,
    #[serde(default, rename = "AllowFunnel")]
    allow_funnel: BTreeMap<String, bool>,
    /// What `tailscale funnel` without `--bg` serves, per session.
    #[serde(default, rename = "Foreground")]
    foreground: BTreeMap<String, Config>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Tcp {
    #[serde(default, rename = "HTTPS")]
    _https: bool,
    #[serde(default, rename = "HTTP")]
    _http: bool,
    #[serde(default, rename = "TCPForward")]
    forward: String,
    #[serde(default, rename = "TerminateTLS")]
    _terminate_tls: String,
    #[serde(default, rename = "ProxyProtocol")]
    _proxy_protocol: IgnoredAny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Web {
    handlers: BTreeMap<String, Handler>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Handler {
    #[serde(default)]
    proxy: String,
    #[serde(default, rename = "Path")]
    _path: IgnoredAny,
    #[serde(default, rename = "Text")]
    _text: IgnoredAny,
    #[serde(default, rename = "AcceptAppCaps")]
    _accept_app_caps: IgnoredAny,
    #[serde(default, rename = "Redirect")]
    _redirect: IgnoredAny,
}

/// The public paths that lead to one of the jobs' ports.
#[derive(Default)]
struct Paths {
    here: BTreeSet<String>,
    /// To another host, which may still be an address of this Mac.
    elsewhere: BTreeSet<String>,
}

impl Paths {
    fn add(&mut self, target: &Target, ports: &BTreeSet<u16>, path: impl FnOnce() -> String) {
        let (paths, port) = match *target {
            Target::Here(port) => (&mut self.here, port),
            Target::Elsewhere(port) => (&mut self.elsewhere, port),
            Target::Portless => return,
        };
        if ports.contains(&port) {
            paths.insert(path());
        }
    }
}

/// The public paths that Funnel forwards to one of `ports`.
fn public_paths(json: &[u8], ports: &BTreeSet<u16>) -> anyhow::Result<Paths> {
    let config: Config = serde_json::from_slice(json).context("unknown answer")?;
    let configs: Vec<&Config> = std::iter::once(&config)
        .chain(config.foreground.values())
        .collect();
    let public: BTreeSet<&str> = configs
        .iter()
        .flat_map(|config| &config.allow_funnel)
        .filter(|(_, allowed)| **allowed)
        .map(|(host, _)| host.as_str())
        .collect();
    let mut paths = Paths::default();
    for config in &configs {
        for (host, web) in &config.web {
            for (mount, handler) in &web.handlers {
                let target = target(&handler.proxy)?;
                if public.contains(host.as_str()) {
                    paths.add(&target, ports, || {
                        format!("https://{host}{mount} -> {}", handler.proxy)
                    });
                }
            }
        }
        for (listen, tcp) in &config.tcp {
            let target = target(&tcp.forward)?;
            let suffix = format!(":{listen}");
            for host in public.iter().filter(|host| host.ends_with(&suffix)) {
                paths.add(&target, ports, || {
                    format!("tcp://{host} -> {}", tcp.forward)
                });
            }
        }
    }
    Ok(paths)
}

/// Where a forwarding target leads.
enum Target {
    Here(u16),
    Elsewhere(u16),
    /// A Unix socket, another host's default port or no target at all.
    Portless,
}

/// Reads a forwarding target: a URL, `host:port` or a bare port.
fn target(target: &str) -> anyhow::Result<Target> {
    if target.is_empty() || target.starts_with("unix:") {
        return Ok(Target::Portless);
    }
    let address = target.split_once("://").map_or(target, |(_, rest)| rest);
    let address = address.split(['/', '?']).next().unwrap_or_default();
    if let Ok(port) = address.parse() {
        return Ok(Target::Here(port));
    }
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (address, None),
    };
    let here = is_this_mac(host);
    match port.and_then(|port| port.parse().ok()) {
        Some(port) if here => Ok(Target::Here(port)),
        Some(port) => Ok(Target::Elsewhere(port)),
        None if here => anyhow::bail!("unknown forwarding target"),
        None => Ok(Target::Portless),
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
