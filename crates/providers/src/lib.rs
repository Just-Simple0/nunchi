pub mod dots;
pub mod inbox;
mod muse;
pub mod pickle;
mod slack;
mod task_events;
mod terminal;
#[cfg(test)]
mod testing;
pub use pickle::keychain;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::config::Config;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use nunchi_core::{Error, Result};

/// Registers one adapter per agent, choosing each configured agent's transport.
/// `echo` is always registered; other agents only when configured (Pickle's private
/// transport carries a terms-of-service risk, so it is opt-in). A config entry for an
/// unknown agent or a transport the agent does not offer is a config error.
pub fn build(config: &Config, home: &Path) -> Result<Vec<Arc<dyn Provider>>> {
    let mut providers: Vec<Arc<dyn Provider>> = vec![Arc::new(Echo)];
    for (id, agent) in &config.agents {
        match (id.as_str(), agent.transport) {
            ("echo", Transport::Local) => {}
            ("pickle", Transport::Official) => providers.push(Arc::new(inbox::Inbox {
                id: id.clone(),
                policy: inbox::Settings::parse(id, agent)?.policy,
                check_in: Some(nunchi_core::model::CheckIn {
                    minimum_minutes: 5,
                    quota_reset_hour: 4,
                }),
            })),
            ("duet", Transport::Official) => providers.push(Arc::new(inbox::Inbox {
                id: id.clone(),
                policy: inbox::Settings::parse(id, agent)?.policy,
                check_in: None,
            })),
            ("pickle", Transport::Private) => providers.push(Arc::new(pickle::Pickle::new(
                pickle::Settings::parse(&agent.extra)?,
                Arc::new(pickle::keychain::Keychain),
                home,
            )?)),
            ("muse", Transport::Private) => providers.push(Arc::new(muse::Muse::new(
                muse::Settings::parse(&agent.extra)?,
                Arc::new(keychain::Keychain),
                home,
            ))),
            ("dots", Transport::Official) => providers.push(Arc::new(dots::Dots::new(
                dots::Settings::parse(agent, home)?,
                Arc::new(keychain::Keychain),
                home,
            ))),
            // Each of these was seen to answer the bot (docs/providers/slack.md).
            ("dots" | "muse" | "pickle" | "duet", Transport::Slack) => {
                providers.push(Arc::new(slack::Slack::new(
                    id,
                    slack::Settings::parse(id, &agent.extra)?,
                    Arc::new(keychain::Keychain),
                    home,
                )))
            }
            ("echo" | "pickle" | "muse" | "dots" | "duet", transport) => {
                return Err(unsupported(id, transport));
            }
            _ => {
                return Err(Error::Config(format!(
                    "unknown agent `{id}` in config.toml"
                )));
            }
        }
    }
    slack::separate_channels(config)?;
    Ok(providers)
}

/// The process an agent needs next to the daemon, listening on a loopback port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    /// nunchi's own inbox, which the agent calls.
    Inbox,
    /// A third-party bridge that `nunchi <agent> serve` turns into.
    Bridge,
}

/// The agent's server, or `None` when the daemon alone reaches it.
pub fn server(agent: &str) -> Option<Server> {
    match agent {
        "dots" => Some(Server::Bridge),
        _ => inbox::front_end(agent).map(|_| Server::Inbox),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// Does not name what was typed: it may be a pasted token.
    #[error(
        "unsupported: only `pickle`, `muse` and `slack` have a login; `slack` is for every agent \
         with the slack transport"
    )]
    Unsupported,
    #[error(transparent)]
    Usage(#[from] clap::Error),
    #[error("{0}")]
    Failed(String),
}

/// Logs in to an agent from the CLI process; `args` are the agent's own login flags. `slack` is
/// not an agent but the transport whose bot token its agents share.
/// The result goes to the OS secret store only, never to the daemon.
pub async fn login(agent: &str, args: &[String], home: &Path) -> Result<(), LoginError> {
    match agent {
        "pickle" => pickle::login::login(args, home).await,
        "muse" => muse::login::login(args, home).await,
        "slack" => slack::login::login(args, home).await,
        _ => Err(LoginError::Unsupported),
    }
}

pub async fn logout(agent: &str, home: &Path) -> Result<(), LoginError> {
    logout_with(agent, home, Arc::new(keychain::Keychain)).await
}

/// `slack_store` holds the Slack bot token; a test passes its own.
async fn logout_with(
    agent: &str,
    home: &Path,
    slack_store: Arc<dyn keychain::SecretStore>,
) -> Result<(), LoginError> {
    match agent {
        "pickle" => pickle::login::logout(home).await,
        "muse" => muse::login::logout(home).await,
        "slack" => slack::login::logout_from(slack_store, home).await,
        _ => Err(LoginError::Unsupported),
    }
}

fn unsupported(agent: &str, transport: Transport) -> Error {
    Error::Config(format!(
        "agent `{agent}` has no `{transport}` transport in config.toml"
    ))
}

/// A test endpoint may only be a loopback address, so a config edit cannot send a credential
/// anywhere else.
fn loopback(agent: &str, raw: &str, scheme: &str) -> Result<reqwest::Url> {
    let error = || Error::Config(format!("[agents.{agent}] expected a loopback {scheme} URL"));
    let mut url = reqwest::Url::parse(raw).map_err(|_| error())?;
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

/// Replies with the prompt it was given; checks the hub end to end without a real agent.
pub struct Echo;

#[async_trait]
impl Provider for Echo {
    fn id(&self) -> &str {
        "echo"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Delivered)?;
        sink.emit(ProviderEvent::Reply(
            format!("echo: {}", task.prompt.raw()).into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(config: &str) -> Result<Vec<String>> {
        let providers = build(&Config::parse(config)?, Path::new("/nonexistent"))?;
        Ok(providers.iter().map(|p| p.id().to_owned()).collect())
    }

    #[test]
    fn echo_is_always_registered() {
        assert_eq!(ids("").unwrap(), ["echo"]);
        assert_eq!(
            ids("[agents.echo]\ntransport = \"local\"").unwrap(),
            ["echo"]
        );
    }

    #[test]
    fn muse_requires_private_transport_and_isolated_loopback_endpoints() {
        let base = "[agents.muse]\ntransport = 'private'\n";
        assert_eq!(ids(base).unwrap(), ["echo", "muse"]);
        assert!(ids("[agents.muse]\ntransport='official'").is_err());
        for extra in [
            "base_url='http://127.0.0.1'",
            "gateway_url='ws://localhost'",
            "base_url='http://localhost'\ngateway_url='ws://example.com'",
            "base_url='http://example.com'\ngateway_url='ws://localhost'",
            "base_url='http://localhost'\ngateway_url='wss://localhost'",
            "unknown=42",
            "strict_pin=0",
            "quiet_secs=0",
        ] {
            assert!(ids(&format!("{base}{extra}")).is_err(), "{extra}");
        }
    }

    #[test]
    fn pickle_is_registered_only_when_opted_in() {
        assert_eq!(
            ids("[agents.pickle]\ntransport = \"private\"").unwrap(),
            ["echo", "pickle"]
        );
        for config in [
            "[agents.pickle]\ntransport = \"slack\"",
            "[agents.pickle]\ntransport = \"private\"\nquiet = 1",
        ] {
            assert!(matches!(ids(config), Err(Error::Config(_))), "{config}");
        }
    }

    #[test]
    fn duet_is_an_inbound_inbox_without_a_check_in_schedule() {
        let config = "[agents.duet]\ntransport = 'official'\npublic_host = 'x'";
        let providers = build(&Config::parse(config).unwrap(), Path::new("/nonexistent")).unwrap();
        let duet = &providers[1];
        assert_eq!(duet.id(), "duet");
        assert!(duet.inbox().is_some());
        assert!(duet.check_in().is_none());
    }

    #[test]
    fn unknown_agent_or_unoffered_transport_is_a_config_error() {
        for config in [
            "[agents.echo]\ntransport = \"slack\"",
            "[agents.duet]\ntransport = \"private\"\npublic_host = \"x\"",
            "[agents.nobody]\ntransport = \"private\"",
        ] {
            assert!(matches!(ids(config), Err(Error::Config(_))), "{config}");
        }
    }
}
