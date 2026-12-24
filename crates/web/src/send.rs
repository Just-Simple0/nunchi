//! Handing a task to an agent from the chat form, exactly once per form.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::html;
use nunchi_core::Error;
use serde::Deserialize;
use tokio::sync::OnceCell;

use crate::App;
use crate::auth::{random, same};
use crate::views;

/// Longest prompt the form takes, in characters.
pub(crate) const MAX_PROMPT_CHARS: usize = 100_000;
/// Room for `MAX_PROMPT_CHARS` of percent-encoded Korean plus the other fields.
pub(crate) const MAX_FORM_BYTES: usize = 1 << 20;
/// Forms remembered; an older one has to be sent again with the fresh id it gets back.
const MAX_FORMS: usize = 256;
/// Sends no browser has confirmed seeing the answer to. None is ever forgotten to make
/// room: at this many, nothing new is taken until the server is restarted.
pub(crate) const MAX_UNCONFIRMED: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// The connection broke after the request left, so the task may or may not exist.
    Unknown,
}

/// Filled once a task was sent: a fingerprint of the agent and text it was sent with, and
/// how that went. The text itself is not kept.
type Cell = Arc<OnceCell<(u64, Sent)>>;

struct Slot {
    id: String,
    cell: Cell,
    /// The send this id was handed out to confirm, after asking about it.
    confirms: Option<u64>,
}

/// Why a send did not get an answer about a task.
enum Stop {
    /// The same words may already have been handed over.
    Ask,
    /// Too many sends are unconfirmed to remember one more.
    Full,
    Daemon(Error),
}

/// The one-time ids of the forms this server handed out, and the sends nobody has seen the
/// answer to. A second post of the same form repeats the answer instead of the task, and
/// the same words from another form are asked about first.
#[derive(Default)]
pub(crate) struct Forms {
    slots: VecDeque<Slot>,
    /// Form id and fingerprint of each send whose answer no browser has shown: on its way,
    /// of unknown outcome, or sent and not yet acknowledged. Oldest first.
    unconfirmed: Vec<(String, u64)>,
    fingerprints: RandomState,
    /// Makes `issue` fail, which only a broken random source would otherwise do.
    #[cfg(test)]
    pub(crate) exhausted: bool,
}

impl Forms {
    pub fn issue(&mut self) -> std::io::Result<String> {
        self.issue_for(None)
    }

    fn issue_for(&mut self, confirms: Option<u64>) -> std::io::Result<String> {
        #[cfg(test)]
        if self.exhausted {
            return Err(std::io::Error::other("no more form ids"));
        }
        let id = random()?;
        if self.slots.len() == MAX_FORMS {
            self.slots.pop_front();
        }
        self.slots.push_back(Slot {
            id: id.clone(),
            cell: Cell::default(),
            confirms,
        });
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) fn issued(&self) -> usize {
        self.slots.len()
    }

    /// The form's cell, and whether this post confirms the send that was asked about. Any
    /// post spends the confirmation, so changed words start afresh.
    fn open(&mut self, id: &str, fingerprint: u64) -> Option<(Cell, bool)> {
        let slot = self.slots.iter_mut().find(|slot| slot.id == id)?;
        let confirmed = slot.confirms.take() == Some(fingerprint);
        Some((slot.cell.clone(), confirmed))
    }

    /// Records a send that is about to go to the daemon, or says why it must not.
    fn begin(&mut self, id: &str, fingerprint: u64, confirmed: bool) -> Result<(), Stop> {
        if !confirmed
            && self
                .unconfirmed
                .iter()
                .any(|(_, other)| *other == fingerprint)
        {
            return Err(Stop::Ask);
        }
        if self.unconfirmed.len() >= MAX_UNCONFIRMED {
            return Err(Stop::Full);
        }
        self.unconfirmed.push((id.to_owned(), fingerprint));
        Ok(())
    }

    /// The daemon did not take this send.
    fn refused(&mut self, id: &str) {
        self.unconfirmed.retain(|(form, _)| form != id);
    }

    /// A browser showed the answer to this form. Earlier sends of the same words were asked
    /// about before this one went out, so they are settled with it.
    fn acknowledge(&mut self, id: &str) {
        let Some(at) = self.unconfirmed.iter().position(|(form, _)| form == id) else {
            return;
        };
        let (_, fingerprint) = self.unconfirmed.remove(at);
        let mut earlier = at;
        self.unconfirmed.retain(|(_, other)| {
            let older = earlier > 0;
            earlier = earlier.saturating_sub(1);
            !(older && *other == fingerprint)
        });
    }
}

#[derive(Deserialize)]
pub(crate) struct SendForm {
    csrf: String,
    form: String,
    agent: String,
    prompt: String,
}

pub(crate) async fn send(State(app): State<Arc<App>>, Form(input): Form<SendForm>) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let prompt = input.prompt.replace("\r\n", "\n");
    if prompt.trim().is_empty() {
        return views::send_failed("보낼 내용을 적어 줘.", None).into_response();
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return views::send_failed("내용이 너무 길어. 10만 자 아래로 줄여 줘.", None)
            .into_response();
    }
    let (opened, fingerprint) = {
        let mut forms = lock(&app);
        let fingerprint = forms.fingerprints.hash_one((&input.agent, &prompt));
        (forms.open(&input.form, fingerprint), fingerprint)
    };
    let Some((cell, confirmed)) = opened else {
        return match lock(&app).issue() {
            Ok(fresh) => views::send_failed(
                "이 화면은 오래됐어. 작업 목록에 없는지 확인하고 다시 눌러 줘.",
                Some(&fresh),
            )
            .into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    };
    // Spawned: a browser that goes away must not leave a half-sent task to be sent again.
    let sender = app.clone();
    let (agent, form) = (input.agent, input.form.clone());
    let outcome = tokio::spawn(async move {
        let mut repeated = true;
        let filled = cell
            .get_or_try_init(|| {
                repeated = false;
                async {
                    lock(&sender).begin(&form, fingerprint, confirmed)?;
                    match sender.client.ask(&agent, &prompt).await {
                        Ok(_) => Ok((fingerprint, Sent::Yes)),
                        // Refused before a task was recorded: the same form may be sent again.
                        Err(err @ (Error::DaemonUnavailable(_) | Error::Remote(_))) => {
                            lock(&sender).refused(&form);
                            Err(Stop::Daemon(err))
                        }
                        Err(_) => Ok((fingerprint, Sent::Unknown)),
                    }
                }
            })
            .await
            .copied();
        filled.map(|(first, sent)| (first, sent, repeated))
    })
    .await;
    match outcome {
        Ok(Ok((first, sent, repeated))) => {
            // The task is sent: failing to issue the next id must not read as "not sent".
            let fresh = lock(&app).issue().ok();
            if first == fingerprint {
                views::sent(&app.secrets, sent, &input.form, fresh.as_deref(), repeated)
            } else {
                // Edited after a lost answer: the box keeps the text that was not sent.
                let shown = (sent == Sent::Yes).then(|| views::seen(&app.secrets, &input.form));
                let answer = views::send_failed(not_sent(sent), fresh.as_deref());
                html! { (answer) @if let Some(shown) = shown { (shown) } }.into_response()
            }
        }
        Ok(Err(Stop::Ask)) => {
            let confirm = lock(&app).issue_for(Some(fingerprint)).ok();
            views::question(&app.secrets.base, confirm.as_deref()).into_response()
        }
        Ok(Err(Stop::Full)) => views::full().into_response(),
        Ok(Err(Stop::Daemon(Error::DaemonUnavailable(_)))) => {
            views::send_failed("데몬이 꺼져 있어서 못 보냈어.", None).into_response()
        }
        Ok(Err(Stop::Daemon(err))) => views::send_refused(&err.to_string()).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct Shown {
    csrf: String,
    form: String,
}

/// The page saying that it showed the answer to a form.
pub(crate) async fn acknowledge(
    State(app): State<Arc<App>>,
    Form(input): Form<Shown>,
) -> StatusCode {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN;
    }
    lock(&app).acknowledge(&input.form);
    StatusCode::NO_CONTENT
}

fn not_sent(first: Sent) -> &'static str {
    match first {
        Sent::Yes => "앞의 글은 이미 보냈어. 지금 글은 안 보냈어. 확인하고 다시 눌러 줘.",
        Sent::Unknown => {
            "앞의 글은 보냈는지 확인하지 못했고, 지금 글은 안 보냈어. 작업 목록을 먼저 확인해."
        }
    }
}

fn lock(app: &App) -> std::sync::MutexGuard<'_, Forms> {
    app.forms.lock().unwrap_or_else(|err| err.into_inner())
}
