#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the daemon is shutting down")]
    ShuttingDown,
    #[error("history reply exceeds {limit} bytes; narrow the history query: lower the limit or add a search term", limit = crate::MAX_REPLY_BYTES)]
    HistoryTooLarge,
    #[error("unknown agent `{0}`")]
    UnknownProvider(String),
    // Keep the leading text equal to ROUTE_DISABLED_PREFIX.
    #[error(
        "route disabled: agent `{agent}` transport `{transport}` was turned off: {reason} \
         (check it, then run `nunchi route enable {agent}`)"
    )]
    RouteDisabled {
        agent: String,
        transport: crate::model::Transport,
        reason: String,
    },
    #[error(
        "agent `{0}` has no disabled route matching the one confirmed; run `nunchi route list`"
    )]
    RouteNotConfirmed(String),
    #[error(
        "the task for agent `{agent}` is too long: {length} characters, limit {limit}; \
         the length counts JSON escaping (a quote, backslash, line break or emoji counts as \
         2 or more, other control characters as up to 6); shorten the task"
    )]
    TaskTooLong {
        agent: String,
        length: usize,
        limit: usize,
    },
    #[error("task `{0}` not found")]
    TaskNotFound(String),
    #[error("nunchi daemon is not running at {0} (start it with `nunchi daemon`)")]
    DaemonUnavailable(String),
    #[error("ledger: {0}")]
    Ledger(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("{0}")]
    Remote(String),
    #[error("config: {0}")]
    Config(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

const ROUTE_DISABLED_PREFIX: &str = "route disabled: ";

impl Error {
    /// Whether this is a disabled route, also when the daemon relayed it as text: IPC
    /// carries errors as messages, so a client sees [`Error::Remote`].
    pub fn is_route_disabled(&self) -> bool {
        matches!(self, Self::RouteDisabled { .. })
            || matches!(self, Self::Remote(message) if message.starts_with(ROUTE_DISABLED_PREFIX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Transport;

    #[test]
    fn disabled_route_is_recognized_after_relay_as_text() {
        let disabled = Error::RouteDisabled {
            agent: "a".into(),
            transport: Transport::Private,
            reason: "blocked".into(),
        };
        assert!(disabled.is_route_disabled());
        assert!(Error::Remote(disabled.to_string()).is_route_disabled());
        assert!(!Error::Remote("unknown agent `a`".into()).is_route_disabled());
    }
}
