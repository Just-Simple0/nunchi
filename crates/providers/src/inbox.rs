use async_trait::async_trait;
use nunchi_core::config::AgentConfig;
use nunchi_core::inbox::{DEFAULT_EXPIRE_SECS, MAX_REPLY_TEXT_BYTES, Policy};
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};
use nunchi_core::{Error, Result};
use serde::Deserialize;

pub struct Settings {
    pub public_host: String,
    pub listen_port: u16,
    pub policy: Policy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    public_host: String,
    listen_port: Option<u16>,
    max_claims: Option<u32>,
    lease_secs: Option<u32>,
    expire_secs: Option<u32>,
    max_reply_bytes: Option<usize>,
}

impl Settings {
    pub fn parse(agent: &AgentConfig) -> Result<Self> {
        if agent.transport != Transport::Official {
            return Err(Error::Config(
                "unsupported: inbox requires official transport".into(),
            ));
        }
        let opts: Options = agent
            .extra
            .clone()
            .try_into()
            .map_err(|e| Error::Config(format!("inbox: {e}")))?;
        let public_host = opts.public_host.to_ascii_lowercase();
        if public_host.len() > 253
            || !public_host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err(Error::Config(
                "expected a public_host without scheme, port or path".into(),
            ));
        }
        let listen_port = opts.listen_port.unwrap_or(8787);
        let policy = Policy {
            max_claims: opts.max_claims.unwrap_or(3),
            lease_secs: opts.lease_secs.unwrap_or(600),
            expire_secs: opts.expire_secs.unwrap_or(DEFAULT_EXPIRE_SECS),
            max_reply_bytes: opts.max_reply_bytes.unwrap_or(65536),
        };
        if policy.max_claims == 0 {
            return Err(Error::Config("max_claims must be positive".into()));
        }
        if !(1..=MAX_REPLY_TEXT_BYTES).contains(&policy.max_reply_bytes) {
            return Err(Error::Config(format!(
                "max_reply_bytes must be in 1..={MAX_REPLY_TEXT_BYTES}"
            )));
        }
        if listen_port == 0 || policy.lease_secs == 0 || policy.expire_secs == 0 {
            return Err(Error::Config("invalid inbox port or timeout".into()));
        }
        Ok(Self {
            public_host,
            listen_port,
            policy,
        })
    }
}

pub struct Inbox {
    pub id: String,
    pub policy: Policy,
    pub check_in: Option<nunchi_core::model::CheckIn>,
}

#[async_trait]
impl Provider for Inbox {
    fn id(&self) -> &str {
        &self.id
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Inbound,
            transport: Transport::Official,
            wakeable: false,
            files: false,
            approvals: false,
        }
    }
    fn inbox(&self) -> Option<Policy> {
        Some(self.policy)
    }
    fn check_in(&self) -> Option<nunchi_core::model::CheckIn> {
        self.check_in
    }
    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        Err(ProviderError::Failed(
            "unsupported: inbox tasks must be claimed".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_core::config::Config;
    #[test]
    fn normalizes_dns_names_and_rejects_invalid_inbox_settings() {
        let parse = |extra: &str| {
            let config = Config::parse(&format!("[agents.alpha]\ntransport='official'\n{extra}"))?;
            Settings::parse(&config.agents["alpha"])
        };
        let valid = parse("public_host='PuB.Example'").unwrap();
        assert_eq!(valid.public_host, "pub.example");
        assert_eq!(valid.listen_port, 8787);
        assert!(parse("public_host='x'\nmax_reply_bytes=173397").is_ok());
        assert_eq!(valid.policy.max_claims, 3);
        assert_eq!(
            parse("public_host='x'\nmax_claims=1")
                .unwrap()
                .policy
                .max_claims,
            1
        );
        for host in [
            "",
            "a..b",
            "-a",
            "a-",
            "https://a",
            "a:443",
            "a/x",
            "a_b",
            "a b",
            "한글",
        ] {
            assert!(parse(&format!("public_host='{host}'")).is_err());
        }
        for extra in [
            "typo=1",
            "listen_port=0",
            "expire_secs=-1",
            "lease_secs=0",
            "max_claims=0",
            "max_claims=-1",
            "max_reply_bytes=0",
            "max_reply_bytes=173398",
        ] {
            assert!(parse(&format!("public_host='x'\n{extra}")).is_err());
        }
        assert!(parse("").is_err());
    }
}
