//! Reads `tailscale funnel status --json`: Tailscale's `ipn.ServeConfig`. A field this does not
//! know makes the whole answer unreadable rather than risking a wrong "nothing is public".

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use anyhow::{Context, ensure};
use serde::Deserialize;
use serde::de::IgnoredAny;

use super::{Service, plist};
use crate::terminal_text;

impl Service<'_> {
    /// Refuses while Funnel still forwards a public path to an installed job's port, which any
    /// process could take once the job is gone. `Some` says why that could not be checked.
    pub(super) fn funnel_check(&self) -> anyhow::Result<Option<String>> {
        let mut ports = BTreeSet::new();
        for job in self.present()? {
            let plist = self.installed_plist(&job)?;
            ports.extend(plist.as_deref().and_then(plist::port));
        }
        if ports.is_empty() {
            return Ok(None);
        }
        let answer = self.host.funnel_status();
        match answer.and_then(|json| public_paths(&json, &ports)) {
            Ok(paths) => {
                ensure!(
                    paths.is_empty(),
                    "Tailscale Funnel still forwards to a port of these services; close these \
                     paths first, then run this again: {}",
                    terminal_text(&paths.join(", "))
                );
                Ok(None)
            }
            Err(err) => Ok(Some(terminal_text(&format!(
                "could not check Tailscale Funnel: {err:#}"
            )))),
        }
    }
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

/// The public paths that Funnel forwards to one of `ports` on this Mac's loopback.
fn public_paths(json: &[u8], ports: &BTreeSet<u16>) -> anyhow::Result<Vec<String>> {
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
    let mut paths = BTreeSet::new();
    for config in &configs {
        for (host, web) in &config.web {
            for (mount, handler) in &web.handlers {
                let reaches = local_port(&handler.proxy)?.is_some_and(|port| ports.contains(&port));
                if reaches && public.contains(host.as_str()) {
                    paths.insert(format!("https://{host}{mount} -> {}", handler.proxy));
                }
            }
        }
        for (listen, tcp) in &config.tcp {
            if !local_port(&tcp.forward)?.is_some_and(|port| ports.contains(&port)) {
                continue;
            }
            let suffix = format!(":{listen}");
            for host in public.iter().filter(|host| host.ends_with(&suffix)) {
                paths.insert(format!("tcp://{host} -> {}", tcp.forward));
            }
        }
    }
    Ok(paths.into_iter().collect())
}

/// The port a forwarding target reaches on the IPv4 loopback: a URL, `host:port` or a bare port.
/// `None` for a target elsewhere, a Unix socket or no target at all.
fn local_port(target: &str) -> anyhow::Result<Option<u16>> {
    if target.is_empty() || target.starts_with("unix:") {
        return Ok(None);
    }
    let address = target.split_once("://").map_or(target, |(_, rest)| rest);
    let address = address.split(['/', '?']).next().unwrap_or_default();
    if let Ok(port) = address.parse() {
        return Ok(Some(port));
    }
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (address, None),
    };
    let local = host == "localhost"
        || host
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
    if !local {
        return Ok(None);
    }
    let port = port.and_then(|port| port.parse().ok());
    port.map(Some).context("unknown forwarding target")
}
