use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::config::Config;
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use nunchi_core::{Error, Result};

/// Registers one adapter per agent, choosing each configured agent's transport.
/// `echo` is always registered; a config entry for an unknown agent or a transport
/// the agent does not offer is a config error.
pub fn build(config: &Config) -> Result<Vec<Arc<dyn Provider>>> {
    let providers: Vec<Arc<dyn Provider>> = vec![Arc::new(Echo)];
    for (id, agent) in &config.agents {
        match (id.as_str(), agent.transport) {
            ("echo", Transport::Local) => {}
            ("echo", transport) => return Err(unsupported(id, transport)),
            _ => {
                return Err(Error::Config(format!(
                    "unknown agent `{id}` in config.toml"
                )));
            }
        }
    }
    Ok(providers)
}

fn unsupported(agent: &str, transport: Transport) -> Error {
    Error::Config(format!(
        "agent `{agent}` has no `{transport}` transport in config.toml"
    ))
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
        sink.emit(ProviderEvent::Reply(format!("echo: {}", task.prompt)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(config: &str) -> Result<Vec<String>> {
        let providers = build(&Config::parse(config)?)?;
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
    fn unknown_agent_or_unoffered_transport_is_a_config_error() {
        for config in [
            "[agents.echo]\ntransport = \"slack\"",
            "[agents.nobody]\ntransport = \"private\"",
        ] {
            assert!(matches!(ids(config), Err(Error::Config(_))), "{config}");
        }
    }
}
