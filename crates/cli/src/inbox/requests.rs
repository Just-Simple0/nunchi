//! What an agent is told about the requests it files for other agents. Both front ends answer
//! with these fields, error names and texts.
use super::{DAEMON_TIMEOUT, Inbox, StatusCode};
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::request::{
    MAX_DAILY, MAX_PENDING, MAX_TEXT_CHARS, Refusal, RequestAction, RequestOutcome, RequestPage,
    RequestStatus, RequestView,
};
use serde::Serialize;

/// The largest body that files a request: the longest text with every character escaped fits.
pub(super) const BODY_LIMIT: usize = 256 * 1024;

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Answer {
    One(Filed),
    All(Overview),
}

/// Times are Unix milliseconds.
#[derive(Serialize)]
pub(super) struct Filed {
    id: String,
    to: String,
    state: RequestStatus,
    created_at: i64,
    expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
    #[serde(flatten)]
    result: Option<Reply>,
}

/// The recipient's words, so they come last. A list leaves them out.
#[derive(Serialize)]
struct Reply {
    truncated: bool,
    answer: nunchi_core::text::ExternalText,
}

#[derive(Serialize)]
pub(super) struct Overview {
    /// Whom the agent can ask.
    recipients: Vec<String>,
    /// How many more requests may wait for the owner now. The daily limit can be reached first.
    remaining_open: u32,
    /// Older requests were left out.
    more: bool,
    requests: Vec<Filed>,
}

/// Why nothing was filed or found. `error` is for programs, `message` says what to do.
#[derive(Serialize)]
pub(super) struct Refused {
    #[serde(skip)]
    pub(super) status: StatusCode,
    error: &'static str,
    pub(super) message: String,
}

impl From<RequestView> for Filed {
    fn from(view: RequestView) -> Self {
        let truncated = view.truncated;
        Self {
            id: view.id,
            to: view.recipient,
            state: view.state,
            created_at: view.created_ms,
            expires_at: view.expires_ms,
            next: view.next,
            result: view.answer.map(|answer| Reply { truncated, answer }),
        }
    }
}

impl Filed {
    /// A failed request has nunchi's own answer, which is left out like any other.
    fn listed(view: RequestView) -> Self {
        Self {
            result: None,
            ..view.into()
        }
    }
}

impl Overview {
    fn new(page: RequestPage<RequestView>, recipients: Vec<String>) -> Self {
        // The ledger never leaves a waiting request out of the page.
        let waiting = page.requests.iter();
        let waiting = waiting.filter(|view| view.state == RequestStatus::Pending);
        Self {
            recipients,
            remaining_open: waiting.fold(MAX_PENDING, |left, _| left.saturating_sub(1)),
            more: page.more,
            requests: page.requests.into_iter().map(Filed::listed).collect(),
        }
    }
}

impl Refused {
    fn new(status: StatusCode, error: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            error,
            message: message.into(),
        }
    }

    /// Only filing can leave something behind, so only its message speaks of what may be stored.
    fn unavailable(filing: bool) -> Self {
        let message = if filing {
            "nunchi gave no usable answer, so a request you were filing may or may not be stored; try again later with the same idempotency_key"
        } else {
            "nunchi gave no usable answer; try again later"
        };
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon_unavailable",
            message,
        )
    }

    /// A body the front end could not read. Says nothing of what was in it.
    pub(super) fn unreadable(status: StatusCode) -> Self {
        if status == StatusCode::PAYLOAD_TOO_LARGE {
            return Refusal::TooLong.into();
        }
        Self::invalid(
            status,
            "send a JSON object with exactly the strings `to`, `text` and `idempotency_key`",
        )
    }

    /// Input of the wrong shape. The text says what to send, and nothing of what came.
    pub(super) fn invalid(status: StatusCode, expected: &'static str) -> Self {
        Self::new(status, "invalid_request", expected)
    }
}

impl From<Refusal> for Refused {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::InvalidKey => Self::new(
                StatusCode::BAD_REQUEST,
                "invalid_key",
                "idempotency_key must be 1 to 128 visible ASCII characters without spaces; send the request again with such a key",
            ),
            Refusal::Off => Self::new(
                StatusCode::FORBIDDEN,
                "requests_off",
                "the owner has not turned on requests from you; tell your user that this is done in the nunchi dashboard, and do not try again before that",
            ),
            Refusal::Missing => Self::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "you have no request with this id; list your requests to see their ids",
            ),
            Refusal::KeyReused => Self::new(
                StatusCode::CONFLICT,
                "key_reused",
                "this idempotency_key already belongs to a request with another text or recipient; use a new key for a new request",
            ),
            Refusal::TooLong => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_long",
                format!(
                    "the text may have at most {MAX_TEXT_CHARS} characters; shorten it and send it again"
                ),
            ),
            Refusal::Empty => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "empty_text",
                "the text has nothing visible in it; write what you ask for",
            ),
            Refusal::InvalidRecipient => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_recipient",
                "you cannot ask this recipient; list your requests and choose one of `recipients`",
            ),
            Refusal::TooManyOpen => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_open",
                format!(
                    "{MAX_PENDING} of your requests already wait for the owner; tell your user, and file another once one is decided or has expired"
                ),
            ),
            Refusal::DailyLimit => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "daily_limit",
                format!("you filed {MAX_DAILY} requests within 24 hours; try again later"),
            ),
        }
    }
}

impl Inbox {
    /// Runs one operation on the requests of the agent whose token this server checks.
    pub(super) async fn request(&self, action: RequestAction) -> Result<Answer, Refused> {
        let filing = matches!(action, RequestAction::File { .. });
        let by_id = matches!(action, RequestAction::Get(_));
        let listing = matches!(action, RequestAction::List);
        let (outcome, recipients) = tokio::join!(self.call(Action::Request(action)), async {
            if listing {
                self.recipients().await
            } else {
                None
            }
        });
        match outcome {
            Some(Outcome::Request(RequestOutcome::Request(view))) => Ok(Answer::One(view.into())),
            Some(Outcome::Request(RequestOutcome::List(page))) => recipients
                .map(|recipients| Answer::All(Overview::new(page, recipients)))
                .ok_or_else(|| Refused::unavailable(filing)),
            Some(Outcome::Request(RequestOutcome::Refused(refusal))) => Err(refusal.into()),
            // A malformed id, which no request can have.
            Some(Outcome::Missing) if by_id => Err(Refusal::Missing.into()),
            None
            | Some(
                Outcome::Missing
                | Outcome::List(_)
                | Outcome::Count(_)
                | Outcome::Task { .. }
                | Outcome::Claimed { .. }
                | Outcome::Replied { .. }
                | Outcome::KeyReused
                | Outcome::ProgressLimit
                | Outcome::RouteOff
                | Outcome::Conflict
                | Outcome::TooLarge
                | Outcome::InvalidKey,
            ) => Err(Refused::unavailable(filing)),
        }
    }

    async fn recipients(&self) -> Option<Vec<String>> {
        let agents = tokio::time::timeout(DAEMON_TIMEOUT, self.client.agents()).await;
        let ids = agents.ok()?.ok()?.into_iter().map(|agent| agent.id);
        Some(ids.filter(|id| *id != self.agent).collect())
    }
}
