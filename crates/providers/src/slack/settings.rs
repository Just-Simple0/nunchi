use std::collections::BTreeMap;
use std::time::Duration;

use nunchi_core::Error;
use nunchi_core::config::Config;
use nunchi_core::model::Transport;
use reqwest::Url;

use super::client::PRODUCTION;
use super::text::escape;
use crate::pickle::{seconds, setting_text};

const MAX_CALL_CHARS: usize = 80;

/// `[agents.<id>]` keys besides `transport`. Unknown keys are config errors.
pub(crate) struct Settings {
    pub(super) base: Url,
    pub(super) channel: String,
    /// Who writes the assistant's messages. For some assistants this is their owner, so a
    /// message counts only when it also came from `app`.
    pub(super) user: String,
    pub(super) app: String,
    /// Text that starts a task instead of a mention, for an assistant that looks for its name.
    pub(super) call: Option<String>,
    pub(super) poll: Duration,
    pub(super) quiet: Duration,
    pub(super) max_wait: Duration,
}

/// Slack encodes ids as a type letter followed by upper-case letters and digits.
fn is_id(text: &str, kinds: &[char]) -> bool {
    text.starts_with(kinds)
        && (9..=32).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl Settings {
    pub fn parse(agent: &str, extra: &toml::Table) -> Result<Self, Error> {
        let invalid =
            |key: &str| Error::Config(format!("[agents.{agent}] invalid or unknown key: {key}"));
        let id = |key: &str, kinds: &[char]| {
            extra
                .get(key)
                .and_then(toml::Value::as_str)
                .filter(|text| is_id(text, kinds))
                .map(str::to_owned)
                .ok_or_else(|| {
                    Error::Config(format!(
                        "[agents.{agent}] {key} must be a Slack id such as {}0123ABCDEF",
                        kinds[0]
                    ))
                })
        };
        let mut settings = Self {
            base: production(),
            channel: id("slack_channel", &['C', 'G'])?,
            user: id("slack_user", &['U', 'W'])?,
            app: id("slack_app", &['A'])?,
            call: None,
            poll: Duration::from_secs(5),
            // Longer than an assistant that checks the channel every 5 minutes may pause.
            quiet: Duration::from_secs(360),
            max_wait: if extra.contains_key("slack_call") {
                // An assistant that checks once an hour can answer a little later than that.
                Duration::from_secs(7200)
            } else {
                Duration::from_secs(3600)
            },
        };
        for (key, value) in extra {
            let duration = || {
                seconds(key, value)
                    .ok()
                    .filter(|d| tokio::time::Instant::now().checked_add(*d).is_some())
                    .ok_or_else(|| invalid(key))
            };
            match key.as_str() {
                "slack_channel" | "slack_user" | "slack_app" => {}
                "slack_call" => {
                    let call = setting_text(key, value)
                        .ok()
                        .filter(|text| text.chars().count() <= MAX_CALL_CHARS)
                        .ok_or_else(|| invalid(key))?;
                    settings.call = Some(call);
                }
                "poll_interval_secs" => settings.poll = duration()?,
                "quiet_secs" => settings.quiet = duration()?,
                "max_wait_secs" => settings.max_wait = duration()?,
                "base_url" => {
                    let raw = setting_text(key, value).map_err(|_| invalid(key))?;
                    settings.base = crate::loopback(agent, &raw, "http")?;
                }
                _ => return Err(invalid(key)),
            }
        }
        Ok(settings)
    }

    /// Slack markup that makes the assistant read a message.
    pub(super) fn address(&self) -> String {
        match &self.call {
            Some(call) => escape(call),
            None => format!("<@{}>", self.user),
        }
    }
}

/// Assistants also answer tasks that do not name them, so in a shared channel two of them could
/// carry out the same booking or payment.
pub(crate) fn separate_channels(config: &Config) -> Result<(), Error> {
    let mut owners = BTreeMap::new();
    for (id, agent) in &config.agents {
        if agent.transport != Transport::Slack {
            continue;
        }
        let channel = agent
            .extra
            .get("slack_channel")
            .and_then(toml::Value::as_str);
        if let Some(other) = channel.and_then(|channel| owners.insert(channel, id)) {
            return Err(Error::Config(format!(
                "[agents.{other}] and [agents.{id}] use the same slack_channel: both assistants \
                 could carry out one task, so give each its own channel"
            )));
        }
    }
    Ok(())
}

pub(super) fn production() -> Url {
    Url::parse(PRODUCTION).expect("constant URL")
}
