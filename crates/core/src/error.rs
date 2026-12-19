#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the daemon is shutting down")]
    ShuttingDown,
    #[error("history reply exceeds {limit} bytes; narrow the history query: lower the limit or add a search term", limit = crate::MAX_REPLY_BYTES)]
    HistoryTooLarge,
    #[error("unknown agent `{0}`")]
    UnknownProvider(String),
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
