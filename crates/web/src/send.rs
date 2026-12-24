//! Handing a task to an agent from the chat form, exactly once per form.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// The connection broke after the request left, so the task may or may not exist.
    Unknown,
}

/// Filled once a task was sent: a fingerprint of the agent and text it was sent with, and
/// how that went. The text itself is not kept.
type Cell = Arc<OnceCell<(u64, Sent)>>;

/// The one-time ids of the forms this server handed out. A second post of the same form
/// repeats the answer instead of the task.
#[derive(Default)]
pub(crate) struct Forms {
    cells: VecDeque<(String, Cell)>,
    fingerprints: RandomState,
    /// Makes `issue` fail, which only a broken random source would otherwise do.
    #[cfg(test)]
    pub(crate) exhausted: bool,
}

impl Forms {
    pub fn issue(&mut self) -> std::io::Result<String> {
        #[cfg(test)]
        if self.exhausted {
            return Err(std::io::Error::other("no more form ids"));
        }
        let id = random()?;
        if self.cells.len() == MAX_FORMS {
            self.cells.pop_front();
        }
        self.cells.push_back((id.clone(), Cell::default()));
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) fn issued(&self) -> usize {
        self.cells.len()
    }

    fn find(&self, id: &str) -> Option<Cell> {
        self.cells
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, cell)| cell.clone())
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
    let (cell, fingerprint) = {
        let forms = lock(&app);
        let fingerprint = forms.fingerprints.hash_one((&input.agent, &prompt));
        (forms.find(&input.form), fingerprint)
    };
    let Some(cell) = cell else {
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
    let client = app.client.clone();
    let agent = input.agent;
    let outcome = tokio::spawn(async move {
        cell.get_or_try_init(|| async {
            match client.ask(&agent, &prompt).await {
                Ok(_) => Ok((fingerprint, Sent::Yes)),
                // Refused before a task was recorded: the same form may be sent again.
                Err(err @ (Error::DaemonUnavailable(_) | Error::Remote(_))) => Err(err),
                Err(_) => Ok((fingerprint, Sent::Unknown)),
            }
        })
        .await
        .copied()
    })
    .await;
    match outcome {
        Ok(Ok((first, sent))) => {
            // The task is sent: failing to issue the next id must not read as "not sent".
            let fresh = lock(&app).issue().ok();
            if first == fingerprint {
                views::sent(sent, fresh.as_deref()).into_response()
            } else {
                // Edited after a lost answer: the box keeps the text that was not sent.
                let answer = views::send_failed(not_sent(sent), fresh.as_deref());
                match sent {
                    Sent::Yes => answer.into_response(),
                    Sent::Unknown => views::unconfirmed(answer),
                }
            }
        }
        Ok(Err(Error::DaemonUnavailable(_))) => {
            views::send_failed("데몬이 꺼져 있어서 못 보냈어.", None).into_response()
        }
        Ok(Err(err)) => views::send_refused(&err.to_string()).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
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
