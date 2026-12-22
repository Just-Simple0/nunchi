use std::path::PathBuf;
use std::time::Duration;

use nunchi_core::config::AgentConfig;
use nunchi_core::model::Transport;
use nunchi_core::{Error, Result};
use reqwest::Url;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    public_base_url: String,
    redirect_uri: String,
    bridge_port: Option<u16>,
    channel: Option<String>,
    poll_interval_secs: Option<u64>,
    max_wait_secs: Option<u64>,
    bridge_command: Option<PathBuf>,
    bridge_url: Option<String>,
}

/// Validated settings shared by the daemon and the foreground launcher.
pub struct Settings {
    public_base_url: String,
    redirect_uri: String,
    port: u16,
    pub bridge_command: Option<PathBuf>,
    pub(super) base: Url,
    pub(super) testing: bool,
    pub(super) channel: String,
    pub(super) poll: Duration,
    pub(super) max_wait: Duration,
}

fn invalid(key: &str) -> Error {
    Error::Config(format!("[agents.dots] invalid {key}"))
}

fn url(raw: &str, key: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| invalid(key))?;
    if !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || raw.contains(['\\', '\u{7f}'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid(key));
    }
    Ok(url)
}

impl Settings {
    pub fn parse(agent: &AgentConfig) -> Result<Self> {
        if agent.transport != Transport::Official {
            return Err(Error::Config(
                "unsupported: dots requires official transport".into(),
            ));
        }
        let opts: Options = agent.extra.clone().try_into().map_err(|_| {
            invalid("or unknown settings (public_base_url and redirect_uri required)")
        })?;
        let public = url(&opts.public_base_url, "public_base_url")?;
        if public.scheme() != "https" || public.path() != "/" || public.query().is_some() {
            return Err(invalid("public_base_url"));
        }
        // Discovery precedes assignment of the actual callback.
        if !opts.redirect_uri.is_empty()
            && url(&opts.redirect_uri, "redirect_uri")?.scheme() != "https"
        {
            return Err(invalid("redirect_uri"));
        }
        let port = opts.bridge_port.unwrap_or(8765);
        if port == 0 {
            return Err(invalid("bridge_port"));
        }
        let testing = opts.bridge_url.is_some();
        let raw = opts
            .bridge_url
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let mut base = url(&raw, "bridge_url")?;
        if base.scheme() != "http"
            || !matches!(base.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
            || base.path() != "/"
            || base.query().is_some()
            || base.port() == Some(0)
        {
            return Err(invalid("bridge_url"));
        }
        if base.host_str() == Some("localhost") {
            base.set_host(Some("127.0.0.1"))
                .map_err(|_| invalid("bridge_url"))?;
        }
        let channel = opts.channel.unwrap_or_else(|| "default".into());
        if !(1..=128).contains(&channel.chars().count())
            || !channel
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            return Err(invalid("channel"));
        }
        if opts
            .bridge_command
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            return Err(invalid("bridge_command"));
        }
        let duration = |secs, key| {
            let d = Duration::from_secs(secs);
            if d.is_zero() || std::time::Instant::now().checked_add(d).is_none() {
                return Err(invalid(key));
            }
            Ok(d)
        };
        Ok(Self {
            public_base_url: opts.public_base_url,
            redirect_uri: opts.redirect_uri,
            port,
            bridge_command: opts.bridge_command,
            base,
            testing,
            channel,
            poll: duration(opts.poll_interval_secs.unwrap_or(5), "poll_interval_secs")?,
            max_wait: duration(opts.max_wait_secs.unwrap_or(3600), "max_wait_secs")?,
        })
    }

    /// Only the bridge's public settings. JSON string quoting is also valid
    /// TOML basic-string quoting for these control-free URLs.
    pub fn bridge_config(&self) -> String {
        format!(
            "public_base_url = {}\nredirect_uri = {}\nhost = \"127.0.0.1\"\nport = {}\ndb_path = \"data/bridge.sqlite3\"\n",
            serde_json::json!(self.public_base_url),
            serde_json::json!(self.redirect_uri),
            self.port
        )
    }
}
