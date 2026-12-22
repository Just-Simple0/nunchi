//! `[agents.pickle]` keys besides `transport`. Unknown keys are config errors.

use std::time::Duration;

use nunchi_core::Error;
use reqwest::Url;

pub(crate) const PRODUCTION: &str = "https://character-api-prod.picklemem.com";

#[derive(Debug, Clone)]
pub struct Settings {
    pub(crate) base_url: Url,
    pub(crate) app_version: String,
    pub(crate) app_build: String,
    pub(crate) poll_interval: Duration,
    pub(crate) quiet: Duration,
    pub(crate) max_wait: Duration,
    pub(crate) card_ttl: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: Url::parse(PRODUCTION).expect("production url"),
            app_version: "1.1.19".into(),
            app_build: "202611071128".into(),
            poll_interval: Duration::from_secs(3),
            quiet: Duration::from_secs(15),
            max_wait: Duration::from_secs(30 * 60),
            card_ttl: Duration::from_secs(6 * 3600),
        }
    }
}

impl Settings {
    pub fn parse(extra: &toml::Table) -> Result<Self, Error> {
        let mut settings = Self::default();
        for (key, value) in extra {
            match key.as_str() {
                "app_version" => settings.app_version = text(key, value)?,
                "app_build" => settings.app_build = text(key, value)?,
                "base_url" => settings.base_url = test_url(&text(key, value)?)?,
                "poll_interval_secs" => settings.poll_interval = seconds(key, value)?,
                "quiet_secs" => settings.quiet = seconds(key, value)?,
                "max_wait_secs" => settings.max_wait = seconds(key, value)?,
                "card_ttl_secs" => settings.card_ttl = seconds(key, value)?,
                _ => return Err(invalid(key, "unknown key")),
            }
        }
        Ok(settings)
    }
}

fn invalid(key: &str, why: &str) -> Error {
    Error::Config(format!("[agents.pickle] {key}: {why}"))
}

pub(crate) fn text(key: &str, value: &toml::Value) -> Result<String, Error> {
    match value.as_str() {
        Some(text) if !text.trim().is_empty() && !text.chars().any(char::is_control) => {
            Ok(text.trim().to_owned())
        }
        _ => Err(invalid(key, "expected a non-empty string")),
    }
}

pub(crate) fn seconds(key: &str, value: &toml::Value) -> Result<Duration, Error> {
    let secs = match value {
        toml::Value::Integer(n) => *n as f64,
        toml::Value::Float(f) => *f,
        _ => return Err(invalid(key, "expected a number of seconds")),
    };
    Duration::try_from_secs_f64(secs)
        .ok()
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| invalid(key, "expected a positive number of seconds"))
}

/// The backend URL may only point at the production host or a loopback test server,
/// so a config edit cannot send the session token anywhere else.
fn test_url(text: &str) -> Result<Url, Error> {
    let url = Url::parse(text).map_err(|err| invalid("base_url", &err.to_string()))?;
    let loopback = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if text.trim_end_matches('/') == PRODUCTION || loopback {
        Ok(url)
    } else {
        Err(invalid(
            "base_url",
            "only a loopback http test server is allowed",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Settings, Error> {
        Settings::parse(&text.parse::<toml::Table>().unwrap())
    }

    #[test]
    fn overrides_apply_and_bad_values_are_rejected() {
        let settings =
            parse("app_build = \"1\"\nquiet_secs = 0.5\nbase_url = \"http://127.0.0.1:9\"")
                .unwrap();
        assert_eq!(settings.app_build, "1");
        assert_eq!(settings.quiet, Duration::from_millis(500));
        assert_eq!(settings.base_url.as_str(), "http://127.0.0.1:9/");
        for bad in [
            "base_url = \"https://example.com\"",
            "quiet_secs = 0",
            "quiet_secs = \"1\"",
            "app_build = \"\"",
            "polling = 1",
        ] {
            assert!(matches!(parse(bad), Err(Error::Config(_))), "{bad}");
        }
    }
}
