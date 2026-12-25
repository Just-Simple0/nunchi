use async_trait::async_trait;
use nunchi_core::config::AgentConfig;
use nunchi_core::inbox::{DEFAULT_EXPIRE_SECS, MAX_REPLY_TEXT_BYTES, Policy};
use nunchi_core::model::{Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};
use nunchi_core::{Error, Result};
use serde::Deserialize;

/// How an agent reaches its inbox over HTTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontEnd {
    /// The `/v1` JSON routes and the one-time token exchange.
    Rest,
    /// Only an MCP Streamable HTTP endpoint at this path.
    Mcp { path: &'static str },
}

/// What differs between the agents that share this adapter.
struct Profile {
    front_end: FrontEnd,
    approval: &'static str,
    listen_port: u16,
    lease_secs: u32,
    expire_secs: u32,
    max_task_chars: Option<usize>,
}

const PICKLE: Profile = Profile {
    front_end: FrontEnd::Rest,
    approval: "결제·메시지 발송·통화·예약 확정은 반드시 피클 승인 카드로 사용자에게 확인받으세요.",
    listen_port: 8787,
    lease_secs: 600,
    expire_secs: DEFAULT_EXPIRE_SECS,
    max_task_chars: None,
};

// Duet checks in every few hours and pauses at its usage limit, so it gets longer deadlines.
const DUET: Profile = Profile {
    front_end: FrontEnd::Mcp { path: "/duet/mcp" },
    // The English names are fixed markers that tests look for.
    approval: "결제(payment), 메일·메시지 발송(sending), 통화(phone_call), 예약 확정(reservation), 삭제(deletion)는 실행 전에 반드시 사용자에게 직접 확인받으세요.",
    listen_port: 8788,
    lease_secs: 3600,
    expire_secs: 259_200,
    // claude.ai cuts tool results at about 150,000 characters; the rest is room for the notice.
    max_task_chars: Some(100_000),
};

fn profile(agent: &str) -> Result<Profile> {
    match agent {
        "pickle" => Ok(PICKLE),
        "duet" => Ok(DUET),
        _ => Err(Error::Config(format!(
            "unsupported: agent `{agent}` has no inbox"
        ))),
    }
}

/// The agent's front end, or `None` when it has no inbox profile.
pub fn front_end(agent: &str) -> Option<FrontEnd> {
    profile(agent).ok().map(|profile| profile.front_end)
}

pub struct Settings {
    pub public_host: String,
    pub listen_port: u16,
    pub policy: Policy,
    pub front_end: FrontEnd,
    /// Tells the agent how to get the user's approval; part of the notice with every delegated task.
    pub approval: &'static str,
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
    pub fn parse(id: &str, agent: &AgentConfig) -> Result<Self> {
        let profile = profile(id)?;
        if agent.transport != Transport::Official {
            return Err(Error::Config(
                "unsupported: the inbox server runs only with transport = \"official\"; the `slack` \
                 transport needs no server, so leave the agent out of `nunchi service install`"
                    .into(),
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
        let listen_port = opts.listen_port.unwrap_or(profile.listen_port);
        let policy = Policy {
            max_claims: opts.max_claims.unwrap_or(3),
            lease_secs: opts.lease_secs.unwrap_or(profile.lease_secs),
            expire_secs: opts.expire_secs.unwrap_or(profile.expire_secs),
            max_reply_bytes: opts.max_reply_bytes.unwrap_or(65536),
            max_task_chars: profile.max_task_chars,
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
            front_end: profile.front_end,
            approval: profile.approval,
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

    fn parse_for(agent: &str, extra: &str) -> Result<Settings> {
        let config = Config::parse(&format!("[agents.{agent}]\ntransport='official'\n{extra}"))?;
        Settings::parse(agent, &config.agents[agent])
    }

    #[test]
    fn each_agent_gets_its_own_front_end_and_defaults() {
        for (agent, front_end, port, lease, expire, max_task_chars) in [
            ("pickle", FrontEnd::Rest, 8787, 600, 86_400, None),
            (
                "duet",
                FrontEnd::Mcp { path: "/duet/mcp" },
                8788,
                3600,
                259_200,
                Some(100_000),
            ),
        ] {
            let settings = parse_for(agent, "public_host='x'").unwrap();
            assert_eq!(settings.front_end, front_end);
            assert_eq!(settings.listen_port, port);
            assert_eq!(settings.policy.lease_secs, lease);
            assert_eq!(settings.policy.expire_secs, expire);
            assert_eq!(settings.policy.max_claims, 3);
            assert_eq!(settings.policy.max_reply_bytes, 65536);
            assert_eq!(settings.policy.max_task_chars, max_task_chars);
        }
        let custom = parse_for("duet", "public_host='x'\nlisten_port=9000\nlease_secs=60").unwrap();
        assert_eq!((custom.listen_port, custom.policy.lease_secs), (9000, 60));
        assert!(parse_for("dots", "public_host='x'").is_err());
    }

    #[test]
    fn normalizes_dns_names_and_rejects_invalid_inbox_settings() {
        let parse = |extra: &str| parse_for("pickle", extra);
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
            "max_task_chars=1",
        ] {
            assert!(parse(&format!("public_host='x'\n{extra}")).is_err());
        }
        assert!(parse("").is_err());
    }
}
