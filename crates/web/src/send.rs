//! Handing a task to an agent from the chat form, exactly once per form.

use std::collections::VecDeque;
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

/// The one-time ids of the forms this server handed out. A cell is filled once its task was
/// sent, so a second post of the same form repeats the answer instead of the task.
#[derive(Default)]
pub(crate) struct Forms(VecDeque<(String, Arc<OnceCell<Sent>>)>);

impl Forms {
    pub fn issue(&mut self) -> std::io::Result<String> {
        let id = random()?;
        if self.0.len() == MAX_FORMS {
            self.0.pop_front();
        }
        self.0.push_back((id.clone(), Arc::default()));
        Ok(id)
    }

    fn find(&self, id: &str) -> Option<Arc<OnceCell<Sent>>> {
        self.0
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
    let Some(cell) = lock(&app).find(&input.form) else {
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
                Ok(_) => Ok(Sent::Yes),
                // Refused before a task was recorded: the same form may be sent again.
                Err(err @ (Error::DaemonUnavailable(_) | Error::Remote(_))) => Err(err),
                Err(_) => Ok(Sent::Unknown),
            }
        })
        .await
        .copied()
    })
    .await;
    match outcome {
        Ok(Ok(sent)) => {
            let fresh = lock(&app).issue();
            match fresh {
                Ok(fresh) => views::sent(sent, &fresh).into_response(),
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        Ok(Err(Error::DaemonUnavailable(_))) => {
            views::send_failed("데몬이 꺼져 있어서 못 보냈어.", None).into_response()
        }
        Ok(Err(err)) => views::send_failed(&format!("못 보냈어: {err}"), None).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn lock(app: &App) -> std::sync::MutexGuard<'_, Forms> {
    app.forms.lock().unwrap_or_else(|err| err.into_inner())
}
