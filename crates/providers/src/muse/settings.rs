use std::time::Duration;

use nunchi_core::Error;
use reqwest::Url;

use super::{auth, gateway};
use crate::pickle::{seconds, setting_text};

#[derive(Clone)]
pub(crate) struct Settings {
    pub base: Url,
    pub gateway: String,
    pub user_agent: String,
    pub poll: Duration,
    pub approvals: Duration,
    pub quiet: Duration,
    pub max_wait: Duration,
    pub card_ttl: Duration,
    pub strict_pin: bool,
}

fn invalid(key: &str) -> Error {
    Error::Config(format!("[agents.muse] invalid or unknown key: {key}"))
}

impl Settings {
    pub fn parse(extra: &toml::Table) -> Result<Self, Error> {
        let mut config = Self {
            base: Url::parse(auth::BASE).map_err(|_| invalid("base_url"))?,
            gateway: gateway::DEFAULT_GW.into(),
            user_agent: auth::DEFAULT_UA.into(),
            poll: Duration::from_secs(20),
            approvals: Duration::from_secs(15),
            quiet: Duration::from_secs(30),
            max_wait: Duration::from_secs(1800),
            card_ttl: Duration::from_secs(21600),
            strict_pin: false,
        };
        for (key, value) in extra {
            let text = || setting_text(key, value).map_err(|_| invalid(key));
            let duration = || {
                seconds(key, value)
                    .ok()
                    .filter(|d| tokio::time::Instant::now().checked_add(*d).is_some())
                    .ok_or_else(|| invalid(key))
            };
            match key.as_str() {
                "base_url" => config.base = loopback(&text()?, "http")?,
                "gateway_url" => config.gateway = loopback(&text()?, "ws")?.into(),
                "user_agent" => config.user_agent = text()?,
                "poll_interval_secs" => config.poll = duration()?,
                "approvals_interval_secs" => config.approvals = duration()?,
                "quiet_secs" => config.quiet = duration()?,
                "max_wait_secs" => config.max_wait = duration()?,
                "card_ttl_secs" => config.card_ttl = duration()?,
                "strict_pin" => config.strict_pin = value.as_bool().ok_or_else(|| invalid(key))?,
                _ => return Err(invalid(key)),
            }
        }
        if extra.contains_key("base_url") != extra.contains_key("gateway_url") {
            return Err(Error::Config(
                "[agents.muse] set both base_url and gateway_url for loopback tests".into(),
            ));
        }
        Ok(config)
    }
}

fn loopback(raw: &str, scheme: &str) -> Result<Url, Error> {
    let error = || Error::Config(format!("[agents.muse] expected a loopback {scheme} URL"));
    let mut url = Url::parse(raw).map_err(|_| error())?;
    if url.scheme() != scheme
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(error());
    }
    if url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1")).map_err(|_| error())?;
    }
    Ok(url)
}
