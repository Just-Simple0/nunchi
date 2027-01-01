//! Handing a task to one or more agents, exactly once per form and agent.

use std::sync::Arc;
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html, html};
use nunchi_core::model::AskOptions;
use nunchi_core::relay::{Language, MAX_CHARS, clean_note};
use nunchi_core::room::{MAX_AGENTS, Room};
use nunchi_core::run::StartRun;
use nunchi_core::text::ExternalText;
use serde::Deserialize;
use tokio::time::{Instant, timeout_at};

use crate::auth::same;
use crate::views;
use crate::{App, Lang};
use axum::Extension;

mod forms;
#[cfg(test)]
pub(crate) use forms::MAX_UNCONFIRMED;
use forms::{Answered, Question, Stop, Words};
pub(crate) use forms::{Forms, Results, Sent};
mod switch;
pub(crate) use switch::{Switched, issue_switch, switch};

/// Longest prompt the form takes, in characters.
pub(crate) const MAX_PROMPT_CHARS: usize = MAX_CHARS;
/// Room for `MAX_PROMPT_CHARS` of percent-encoded Korean plus the other fields.
pub(crate) const MAX_FORM_BYTES: usize = 1 << 20;
/// How long each of several sends may take before the others are answered for without it.
/// Leaves time to draw the page before `ANSWER_WITHIN`.
pub(crate) const EACH_WITHIN: Duration = Duration::from_secs(15);

/// The reply a press passes on.
#[derive(Clone, Hash)]
pub(crate) struct Relayed {
    /// The task whose reply it is.
    pub source: String,
    pub note: String,
}

/// One press of a send button.
#[derive(Clone, Default)]
pub(crate) struct Press {
    /// The one-time id of the form.
    pub form: String,
    /// Everyone the text goes to, each once.
    pub agents: Vec<String>,
    pub room: Option<String>,
    pub text: ExternalText,
    pub relayed: Option<Relayed>,
    /// How the page said that the replies are passed on.
    pub run: Option<StartRun>,
}

impl Press {
    /// What the composer of a room that passes replies on by itself sends, but for the text.
    pub fn automatic(room: &Room, lang: Lang) -> Self {
        Self {
            agents: room.relay.receiver(0).cloned().into_iter().collect(),
            room: Some(room.id.clone()),
            run: Some(StartRun {
                order: room.relay.order.clone(),
                hand_overs: room.relay.hand_overs,
                language: lang.into(),
            }),
            ..Self::default()
        }
    }

    /// Everything the page showed that this press may not differ from: all of a preview, and
    /// whom an automatic room passes the replies to and how often. `None` for any other form,
    /// where the reader chooses.
    fn shown(&self, forms: &Forms) -> Option<u64> {
        let Self {
            agents, room, text, ..
        } = self;
        match (&self.relayed, &self.run) {
            (None, None) => None,
            (Some(relayed), _) => Some(forms.fingerprint((agents, room, text.raw(), relayed))),
            (None, Some(run)) => {
                Some(forms.fingerprint((agents, room, &run.order, run.hand_overs)))
            }
        }
    }

    /// What counts as the same words. Each preview of a reply has its own code in the text,
    /// so a relayed reply goes by its source and the note as it is sent.
    fn words(&self, forms: &Forms) -> Words {
        let relayed = self.relayed.as_ref();
        let relayed = relayed.map(|relayed| (&relayed.source, clean_note(&relayed.note)));
        let print = |agents: &[&String]| match &relayed {
            Some(relayed) => forms.fingerprint((agents, true, relayed)),
            None => forms.fingerprint((agents, false, self.text.raw())),
        };
        let mut everyone: Vec<&String> = self.agents.iter().collect();
        everyone.sort_unstable();
        Words {
            press: print(&everyone),
            each: self
                .agents
                .iter()
                .map(|agent| (agent.clone(), print(&[agent])))
                .collect(),
        }
    }
}

/// What came of a press.
pub(crate) enum Answer {
    /// This server does not know the form's id, or not for this kind of press.
    Stale,
    /// The form was already used for something else, with these results if it is done.
    Used(Option<Results>),
    /// Something went, or may have. `repeated` when an earlier press of this form did it.
    Done { results: Results, repeated: bool },
    /// Certainly nothing went to anyone, so the form may be used again.
    Refused(Results),
    /// Nothing went: some agents may already have the words.
    Ask(Asked),
    /// Too many sends are unconfirmed; nothing went.
    Full,
}

/// A question on its way to the reader.
pub(crate) struct Asked {
    pub input: Arc<Press>,
    /// The agents that may already have the words.
    pub about: Vec<String>,
    press: u64,
    covers: u64,
    shown: Option<u64>,
}

impl Asked {
    /// The id that sends the words anyway. The time to read the question starts here, so this
    /// comes last, when the page is otherwise ready.
    pub fn confirm(&self, app: &App) -> Option<String> {
        let question = Question {
            press: self.press,
            covers: self.covers,
            about: self.about.clone(),
            at: Instant::now(),
        };
        lock(app).issue_for(Some(question), self.shown).ok()
    }
}

/// Sends what was pressed. Whether any agent has to be asked about is settled for all of
/// them before anything goes to one.
pub(crate) async fn press(app: &Arc<App>, press: Press) -> Answer {
    let press = Arc::new(press);
    let (opened, words, shown) = {
        let mut forms = lock(app);
        let words = press.words(&forms);
        let shown = press.shown(&forms);
        let opened = forms.open(&press.form, words.press, shown);
        (opened, words, shown)
    };
    let Some((cell, answered)) = opened else {
        return Answer::Stale;
    };
    // Other words than the ones this form is still sending: they have not gone anywhere, and
    // waiting for the first send would only end in an unclear answer.
    let other_words = lock(app)
        .sending(&press.form)
        .is_some_and(|sending| sending != words.press);
    if other_words && !cell.initialized() {
        return Answer::Used(None);
    }
    let pressed = words.press;
    let sender = app.clone();
    let sent = press.clone();
    // Spawned: a browser that goes away must not leave a half-sent task to be sent again.
    let outcome = tokio::spawn(async move {
        let mut repeated = true;
        let filled = cell
            .get_or_try_init(|| {
                repeated = false;
                deliver(&sender, sent, words, answered)
            })
            .await
            .cloned();
        filled.map(|(first, results)| (first, results, repeated))
    })
    .await;
    match outcome {
        Ok(Ok((first, results, _))) if first != pressed => Answer::Used(Some(results)),
        Ok(Ok((_, results, repeated))) => Answer::Done { results, repeated },
        Ok(Err(Stop::Refused(results))) => Answer::Refused(results),
        Ok(Err(Stop::Full)) => Answer::Full,
        Ok(Err(Stop::Ask(covers, about))) => Answer::Ask(Asked {
            input: press,
            about,
            press: pressed,
            covers,
            shown,
        }),
        // The tasks may have gone before the failure.
        Err(_) => {
            lock(app).abandon(&press.form);
            let unknown = |agent: &String| (agent.clone(), Sent::Unknown);
            Answer::Done {
                results: press.agents.iter().map(unknown).collect(),
                repeated: false,
            }
        }
    }
}

/// An id that sends only what a page with this press shows.
pub(crate) fn issue_shown(app: &App, press: &Press) -> std::io::Result<String> {
    let mut forms = lock(app);
    let shown = press.shown(&forms);
    forms.issue_for(None, shown)
}

/// Hands the words to every agent at once, so that none waits for another.
async fn deliver(
    app: &Arc<App>,
    press: Arc<Press>,
    words: Words,
    answered: Answered,
) -> Result<(u64, Results), Stop> {
    let numbers = lock(app).begin(&press.form, &words, answered)?;
    let within = Instant::now() + EACH_WITHIN;
    // A single send from the composer waits for as long as the page does, whose script says
    // what became of it.
    let bounded = press.agents.len() > 1 || press.relayed.is_some();
    let sends: Vec<_> = numbers
        .iter()
        .enumerate()
        .map(|(index, &number)| tokio::spawn(hand_over(app.clone(), press.clone(), index, number)))
        .collect();
    let mut results = Vec::new();
    for ((agent, &number), send) in press.agents.iter().zip(&numbers).zip(sends) {
        let ended = if bounded {
            timeout_at(within, send).await.ok()
        } else {
            Some(send.await)
        };
        let sent = match ended {
            Some(Ok(sent)) => sent,
            Some(Err(_)) => {
                lock(app).finish(number);
                Sent::Unknown
            }
            // It goes on by itself, and may still arrive.
            None => Sent::Unknown,
        };
        if matches!(sent, Sent::Unknown) {
            lock(app).doubt(number);
        }
        results.push((agent.clone(), sent));
    }
    let results: Results = results.into();
    if results.iter().all(|(_, sent)| matches!(sent, Sent::No(_))) {
        return Err(Stop::Refused(results));
    }
    Ok((words.press, results))
}

async fn hand_over(app: Arc<App>, press: Arc<Press>, index: usize, number: u64) -> Sent {
    let agent = &press.agents[index];
    let key = format!("{}-{:016x}", press.form, lock(&app).fingerprint(agent));
    let options = AskOptions {
        idempotency_key: Some(&key),
        room_id: press.room.as_deref(),
        source_task_id: press.relayed.as_ref().map(|relayed| &*relayed.source),
        run: press.run.as_ref(),
    };
    match app.client.ask_with(agent, press.text.raw(), options).await {
        Ok(submission) => {
            lock(&app).finish(number);
            Sent::Yes(submission.task.id)
        }
        // Certainly no task was recorded: the same form may be sent again.
        Err(err) if !err.is_outcome_unknown() => {
            lock(&app).refused(number);
            Sent::No(Arc::new(err))
        }
        Err(_) => {
            lock(&app).finish(number);
            Sent::Unknown
        }
    }
}

/// Browsers send every line break of a form as CRLF.
pub(crate) fn line_feeds(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Takes one more receiver off a form, each once, or says in both languages why it cannot.
pub(crate) fn add_receiver(
    agents: &mut Vec<String>,
    agent: String,
) -> Result<(), (&'static str, &'static str)> {
    if agent.is_empty() {
        return Err(NOBODY);
    }
    if !agents.contains(&agent) {
        if agents.len() == MAX_AGENTS {
            return Err((
                "안 보냈어. 비서는 한 번에 10개까지 고를 수 있어.",
                "Not sent. Choose at most 10 assistants at once.",
            ));
        }
        agents.push(agent);
    }
    Ok(())
}

const NOBODY: (&str, &str) = (
    "안 보냈어. 받을 비서를 골라 줘.",
    "Not sent. Choose at least one assistant.",
);

/// Without the page script the answer is a page of its own, and gets a way back.
pub(crate) async fn send(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let room = fields.iter().find(|(field, _)| field == "room");
    let mut back = (!headers.contains_key("hx-request"))
        .then(|| views::way_back(lang, &app.secrets.base, room.map(|(_, id)| &**id)));
    let answer = answer(lang, app, fields, &mut back).await;
    let Some(back) = back else { return answer };
    if answer.status() != StatusCode::OK {
        return answer;
    }
    let (parts, body) = answer.into_parts();
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let body = [&body[..], back.into_string().as_bytes()].concat();
    Response::from_parts(parts, body.into())
}

async fn answer(
    lang: Lang,
    app: Arc<App>,
    fields: Vec<(String, String)>,
    back: &mut Option<maud::Html>,
) -> Response {
    let mut allowed = false;
    let mut input = Press::default();
    let mut receivers = Ok(());
    let mut run = StartRun {
        order: Vec::new(),
        hand_overs: 0,
        language: Language::from(lang),
    };
    for (field, value) in fields {
        match field.as_str() {
            "csrf" => allowed = same(&app.secrets.csrf, &value),
            "form" => input.form = value,
            // One for each box that is ticked.
            "agent" => receivers = receivers.and(add_receiver(&mut input.agents, value)),
            "prompt" => input.text = line_feeds(&value).into(),
            "room" => input.room = Some(value),
            "path" => run.order.push(value),
            "hand_overs" => run.hand_overs = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    if !allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let turned_down = |ko, en| views::send_failed(views::said(lang, ko, en), None).into_response();
    if let Err((ko, en)) = receivers {
        return turned_down(ko, en);
    }
    if input.text.raw().trim().is_empty() {
        return turned_down("보낼 내용을 적어 줘.", "Enter a task to send.");
    }
    if input.text.raw().chars().count() > MAX_PROMPT_CHARS {
        return turned_down(
            "내용이 너무 길어. 10만 자 아래로 줄여 줘.",
            "Too long. Shorten the task to 100,000 characters or fewer.",
        );
    }
    if input.agents.is_empty() {
        return turned_down(NOBODY.0, NOBODY.1);
    }
    if input.room.is_none() && input.agents.len() > 1 {
        return turned_down(
            "안 보냈어. 방 밖에서는 비서 하나에게만 맡길 수 있어.",
            "Not sent. Outside a room, a task goes to one assistant.",
        );
    }
    // Only the form of an automatic room has these.
    input.run = (!run.order.is_empty()).then_some(run);
    let (form, chosen) = (input.form.clone(), input.agents.len());
    let room = input.room.clone();
    let shown = input.shown(&lock(&app));
    let answer = press(&app, input).await;
    // The task may be sent: failing to issue the next id must not read as "not sent".
    let fresh = || lock(&app).issue_for(None, shown).ok();
    match answer {
        // What was posted may not be what the page showed, so it gets no id to go with.
        Answer::Stale if shown.is_some() => turned_down(
            "안 보냈어. 이 화면이 오래됐거나 보여 준 순서와 달라. 작업 목록을 확인하고 화면을 새로 고쳐 줘.",
            "Not sent. This page is out of date or does not match the order it showed. Check the task list, then refresh the page.",
        ),
        Answer::Stale => match fresh() {
            Some(fresh) => views::send_failed(
                views::said(lang, "이 화면은 오래됐어. 작업 목록에 없는지 확인하고 다시 눌러 줘.", "This form is out of date. Check that the task isn't in the task list before pressing Send again."),
                Some(&fresh),
            )
            .into_response(),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Answer::Used(first) => {
            // Edited after a lost answer: the box keeps the text that was not sent. It may be
            // the same text for fewer agents, so the first send stays asked about.
            let why = not_sent(lang, &app.secrets.base, first.as_ref());
            views::send_failed(why, fresh().as_deref()).into_response()
        }
        Answer::Done { results, repeated } => views::sent(
            lang,
            &app.secrets,
            &results,
            &form,
            fresh().as_deref(),
            repeated,
        ),
        Answer::Refused(results) => {
            let base = &app.secrets.base;
            html! {
                (views::none_sent(lang, base, &results))
                (views::offer_stop(lang, base, room.as_deref(), &results))
            }
            .into_response()
        }
        Answer::Ask(asked) => {
            let named = if chosen > 1 { &asked.about[..] } else { &[] };
            let confirm = asked.confirm(&app);
            if let Some(id) = &confirm && let Some(back) = back.take() {
                let question = views::question(lang, &app.secrets.base, named, None);
                return views::send_again(lang, &app.secrets, &asked.input, id, question, back).into_response();
            }
            views::question(lang, &app.secrets.base, named, confirm.as_deref()).into_response()
        }
        Answer::Full => views::full(lang, &app.secrets.base).into_response(),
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

#[derive(Deserialize)]
pub(crate) struct ForgetForm {
    csrf: String,
    upto: u64,
}

/// The owner clearing the sends whose answer nobody saw, after looking at the task list.
pub(crate) async fn forget(State(app): State<Arc<App>>, Form(input): Form<ForgetForm>) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let forgot = lock(&app).forget(input.upto);
    Redirect::to(&format!("{}/tasks?forgot={forgot}", app.secrets.base)).into_response()
}

/// The text now in the box did not go: `first` is what came of the one before it.
fn not_sent(lang: Lang, base: &str, first: Option<&Results>) -> Html {
    match first {
        Some(results) if results.iter().all(|(_, sent)| matches!(sent, Sent::Yes(_))) => {
            views::said(lang, "앞의 글은 이미 보냈어. 지금 글은 안 보냈어. 확인하고 다시 눌러 줘.", "The previous task was sent. The current task was not sent. Check it and press Send again.")
        }
        Some(results) if results.len() > 1 => html! {
            (views::said(lang, "지금 글은 안 보냈어. 앞의 글은 이렇게 됐어.", "The current task was not sent. This is what happened to the previous one."))
            (views::results(lang, base, results))
        },
        _ => views::check_the_list(
            lang,
            base,
            lang.bound("앞의 글은 보냈는지 확인하지 못했고, 지금 글은 안 보냈어. ", "Could not confirm whether the previous task was sent. The current task was not sent. "),
        ),
    }
}

pub(crate) fn lock(app: &App) -> std::sync::MutexGuard<'_, Forms> {
    app.forms.lock().unwrap_or_else(|err| err.into_inner())
}
