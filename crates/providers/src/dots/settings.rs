use std::path::{Path, PathBuf};
use std::time::Duration;

use nunchi_core::config::AgentConfig;
use nunchi_core::model::Transport;
use nunchi_core::{Error, Result};
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    public_base_url: String,
    redirect_uri: String,
    bridge_port: Option<u16>,
    channel: Option<String>,
    poll_interval_secs: Option<u64>,
    max_wait_secs: Option<u64>,
    bridge_python: Option<PathBuf>,
    bridge_socket: Option<PathBuf>,
}

/// Validated settings shared by the daemon and the foreground launcher.
pub struct Settings {
    public_base_url: String,
    redirect_uri: String,
    pub port: u16,
    pub python: PathBuf,
    pub directory: PathBuf,
    pub socket: PathBuf,
    pub(super) test_scope: Option<String>,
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
    pub fn parse(agent: &AgentConfig, home: &Path) -> Result<Self> {
        if agent.transport != Transport::Official {
            return Err(Error::Config(
                "unsupported: dots-bridge runs only with transport = \"official\"; the `slack` \
                 transport needs no bridge, so leave `dots` out of `nunchi service install`"
                    .into(),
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
        let root = home.join("dots");
        if root.is_symlink() {
            return Err(Error::Config("dots directory must not be a symlink".into()));
        }
        let python = opts
            .bridge_python
            .unwrap_or_else(|| root.join("venv/bin/python"));
        if !python.is_absolute() {
            return Err(invalid("bridge_python"));
        }
        let production = root.join("bridge.sock");
        let (directory, socket, test_scope) = match opts.bridge_socket {
            None => (root, production, None),
            Some(socket) => {
                let name = socket.file_name().ok_or_else(|| invalid("bridge_socket"))?;
                let parent = socket.parent().ok_or_else(|| invalid("bridge_socket"))?;
                if !socket.is_absolute() || socket.is_symlink() {
                    return Err(invalid("bridge_socket"));
                }
                // A test path must never reclaim the production listener, even
                // through a directory alias or a case-insensitive filesystem.
                if name.eq_ignore_ascii_case("bridge.sock") {
                    let resolved = parent
                        .canonicalize()
                        .map_err(|_| invalid("bridge_socket"))?;
                    if root.canonicalize().is_ok_and(|dir| dir == resolved) {
                        return Err(invalid("bridge_socket"));
                    }
                }
                let scope = format!(
                    "test-{:x}",
                    Sha256::digest(socket.as_os_str().as_encoded_bytes())
                );
                (root.join(&scope), socket, Some(scope))
            }
        };
        let channel = opts.channel.unwrap_or_else(|| "default".into());
        if !(1..=128).contains(&channel.chars().count())
            || !channel
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            return Err(invalid("channel"));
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
            python,
            directory,
            socket,
            test_scope,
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
