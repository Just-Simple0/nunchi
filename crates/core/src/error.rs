use crate::text::ExternalText;

/// A variant that prints its cause does not also expose it as `source`, so a printed error chain
/// shows each cause once.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the daemon is shutting down")]
    ShuttingDown,
    #[error("history reply exceeds {limit} bytes; narrow the history query: lower the limit or add a search term", limit = crate::MAX_REPLY_BYTES)]
    HistoryTooLarge,
    #[error("reply exceeds {limit} bytes", limit = crate::MAX_REPLY_BYTES)]
    ReplyTooLarge,
    #[error("{}", unknown_agent(.0.shown().as_ref()))]
    UnknownProvider(ExternalText),
    #[error("{}", disabled(agent, transport, &reason.shown()))]
    RouteDisabled {
        agent: String,
        transport: crate::model::Transport,
        reason: ExternalText,
    },
    #[error(
        "agent `{0}` has no disabled route matching the one confirmed; run `nunchi route list`"
    )]
    RouteNotConfirmed(String),
    #[error(
        "the task for agent `{agent}` is too long: {length} characters, limit {limit}, \
         including escaping and added instructions; shorten the task"
    )]
    TaskTooLong {
        agent: String,
        length: usize,
        limit: usize,
    },
    /// The key must keep naming one request, so this never falls back to a second task.
    #[error(
        "this idempotency key already belongs to task `{task_id}` of agent `{agent}`, which has \
         another {differs}; this call sent nothing; use a new key for a new task"
    )]
    IdempotencyKeyReused {
        agent: String,
        task_id: String,
        /// `prompt`, `room` or `source`.
        differs: &'static str,
    },
    #[error(
        "invalid idempotency key: use 1 to 128 ASCII letters, digits or punctuation marks, \
         without spaces; nothing was sent"
    )]
    InvalidIdempotencyKey,
    #[error("{}", missing("task", .0.shown().as_ref()))]
    TaskNotFound(ExternalText),
    #[error("{}", missing("room", .0.shown().as_ref()))]
    RoomNotFound(ExternalText),
    #[error("this room is archived; restore it first")]
    RoomArchived,
    #[error("this agent is not in the room; nothing was sent")]
    AgentNotInRoom,
    #[error("{}", missing_source(.0.shown().as_ref()))]
    SourceNotFound(ExternalText),
    #[error("only the reply of a completed task can be passed on; nothing was sent")]
    SourceNotCompleted,
    #[error("a reply can be passed on only inside its own room; nothing was sent")]
    SourceInOtherRoom,
    #[error("invalid room name: use 1 to 80 characters, without line breaks or control characters")]
    InvalidRoomName,
    #[error("invalid room agents: choose 1 to 10 different agents")]
    InvalidRoomAgents,
    #[error("invalid room id: use 1 to 64 ASCII letters, digits or hyphens")]
    InvalidRoomId,
    #[error("this room id already belongs to a room with another name or other agents")]
    RoomIdTaken,
    #[error("there are already 200 open rooms; archive one first")]
    TooManyRooms,
    #[error(
        "invalid way to pass replies on: use 1 to 10 hand-overs and different agents of the room, \
         at least 2 for the automatic mode"
    )]
    InvalidRelay,
    #[error("the room does not pass replies on the way this request says; nothing was sent")]
    RunNotAsShown,
    #[error(
        "replies are being passed on automatically in this room; stop that first; nothing was sent"
    )]
    RunActive,
    #[error("{}", missing("run", .0.shown().as_ref()))]
    RunNotFound(ExternalText),
    #[error(
        "nunchi daemon is not running at {0} (start it with `nunchi daemon`; if you installed \
         the services, check them with `nunchi service status`)"
    )]
    DaemonUnavailable(String),
    /// Another daemon holds this home's lock.
    #[error("a daemon is already running for this home")]
    DaemonRunning,
    #[error("ledger: {0}")]
    Ledger(rusqlite::Error),
    #[error("{COMMIT_PREFIX}{0}; check the recorded state before trying again")]
    Commit(rusqlite::Error),
    #[error("io: {0}")]
    Io(std::io::Error),
    /// The daemon socket could not be opened, so nothing was sent.
    #[error("io: {0}")]
    Connect(std::io::Error),
    #[error("protocol: {0}")]
    Protocol(String),
    /// Refused by the client before connecting.
    #[error("protocol: request exceeds {0} bytes")]
    RequestTooLarge(usize),
    /// The daemon answered in another version. A daemon refuses a request of a version other
    /// than its own before running it, and every later version has to keep doing so.
    #[error(
        "protocol: daemon speaks protocol {daemon}, this client speaks {client}; \
         restart the daemon with the same build as this client"
    )]
    VersionMismatch { daemon: u32, client: u32 },
    /// The daemon speaks this protocol version but refused the request before running it: it
    /// does not know the request or one of its fields, as an older build does not.
    #[error(
        "the daemon is another build and does not know this request; \
         restart the daemon with the same build as this client"
    )]
    DaemonOutdated,
    #[error("{}", .0.shown())]
    Remote(ExternalText),
    #[error("config: {0}")]
    Config(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Self::Ledger(err)
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

const ROUTE_DISABLED_PREFIX: &str = "route disabled: ";
const COMMIT_PREFIX: &str = "ledger commit outcome unknown: ";

fn unknown_agent(name: &str) -> String {
    format!("unknown agent `{name}`")
}

fn missing(kind: &str, id: &str) -> String {
    format!("{kind} `{id}` not found")
}

fn missing_source(id: &str) -> String {
    format!("the task `{id}` whose reply is passed on was not found; nothing was sent")
}

fn disabled(agent: &str, transport: &crate::model::Transport, reason: &str) -> String {
    format!(
        "{ROUTE_DISABLED_PREFIX}agent `{agent}` transport `{transport}` was turned off: {reason} \
         (check it, then run `nunchi route enable {agent}`)"
    )
}

impl Error {
    /// IPC and fenced responses carry original text, not the human-facing Display form.
    pub fn for_delivery(&self) -> ExternalText {
        match self {
            Self::UnknownProvider(id) => unknown_agent(id.raw()).into(),
            Self::TaskNotFound(id) => missing("task", id.raw()).into(),
            Self::RoomNotFound(id) => missing("room", id.raw()).into(),
            Self::SourceNotFound(id) => missing_source(id.raw()).into(),
            Self::RunNotFound(id) => missing("run", id.raw()).into(),
            Self::RouteDisabled {
                agent,
                transport,
                reason,
            } => disabled(agent, transport, reason.raw()).into(),
            Self::Remote(message) => message.clone(),
            _ => self.to_string().into(),
        }
    }

    /// Whether the daemon may have stored a change despite the error.
    ///
    /// Only the errors that certainly recorded nothing are named, so a new kind of error
    /// counts as unknown until someone shows otherwise.
    pub fn is_outcome_unknown(&self) -> bool {
        if let Self::Remote(message) = self {
            return message.raw().starts_with(COMMIT_PREFIX);
        }
        !matches!(
            self,
            Self::DaemonUnavailable(_)
                | Self::Connect(_)
                | Self::RequestTooLarge(_)
                | Self::VersionMismatch { .. }
                | Self::DaemonOutdated
        )
    }

    /// Whether this is a disabled route, also when the daemon relayed it as text: IPC
    /// carries errors as messages, so a client sees [`Error::Remote`].
    pub fn is_route_disabled(&self) -> bool {
        matches!(self, Self::RouteDisabled { .. })
            || matches!(self, Self::Remote(message) if message.raw().starts_with(ROUTE_DISABLED_PREFIX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Transport;
    use crate::provider::ProviderError;

    #[test]
    fn rejected_identifiers_are_revealed_only_for_people() {
        let id = "left\u{202e}right";
        for error in [
            Error::UnknownProvider(id.into()),
            Error::TaskNotFound(id.into()),
            Error::RoomNotFound(id.into()),
            Error::SourceNotFound(id.into()),
            Error::RunNotFound(id.into()),
        ] {
            let message = error.for_delivery();
            assert!(message.raw().contains(id));
            assert_eq!(
                error.to_string(),
                message.raw().replace(id, r"left\u{202e}right")
            );
        }
    }

    #[test]
    fn provider_state_error_shows_its_cause_once() {
        let err = ProviderError::State(std::io::Error::other("boom").into());
        assert_eq!(err.to_string().matches("boom").count(), 1);
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn an_error_that_may_follow_a_send_is_unknown_unless_named() {
        assert!(Error::ShuttingDown.is_outcome_unknown());
        assert!(Error::Io(std::io::Error::other("cut")).is_outcome_unknown());
        assert!(!Error::Connect(std::io::Error::other("denied")).is_outcome_unknown());
        assert!(!Error::Remote("unknown agent `a`".into()).is_outcome_unknown());
        assert!(!Error::Remote(format!("ledger: {COMMIT_PREFIX}x").into()).is_outcome_unknown());
    }

    #[test]
    fn disabled_route_is_recognized_after_relay_as_text() {
        let disabled = Error::RouteDisabled {
            agent: "a".into(),
            transport: Transport::Private,
            reason: "blocked".into(),
        };
        assert!(disabled.is_route_disabled());
        assert!(Error::Remote(disabled.to_string().into()).is_route_disabled());
        assert!(!Error::Remote("unknown agent `a`".into()).is_route_disabled());
    }
}
