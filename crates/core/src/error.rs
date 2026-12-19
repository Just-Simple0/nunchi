#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the daemon is shutting down")]
    ShuttingDown,
    #[error("unknown agent `{0}`")]
    UnknownProvider(String),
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
