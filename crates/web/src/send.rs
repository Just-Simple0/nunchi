//! Handing a task to an agent from the chat form, exactly once per form.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::AskOptions;
use serde::Deserialize;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::auth::{random, same};
use crate::views;
use crate::{App, Lang};
use axum::Extension;

/// Longest prompt the form takes, in characters.
pub(crate) const MAX_PROMPT_CHARS: usize = 100_000;
/// Room for `MAX_PROMPT_CHARS` of percent-encoded Korean plus the other fields.
pub(crate) const MAX_FORM_BYTES: usize = 1 << 20;
/// Forms remembered; an older one has to be sent again with the fresh id it gets back.
const MAX_FORMS: usize = 256;
/// Sends no browser has confirmed seeing the answer to. None is ever forgotten to make
/// room: at this many, nothing new is taken until an acknowledgement or a refusal frees a
/// place, or the server is restarted.
pub(crate) const MAX_UNCONFIRMED: usize = 1024;
/// A question has to be on screen this long to have been read: a confirmation that comes
/// sooner is the rest of a double click, and is asked again.
const READ_TIME: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// The request left and no readable answer came back, so the task may or may not exist.
    Unknown,
}

/// Filled once a task was sent: a fingerprint of the agent and text it was sent with, and
/// how that went. The text itself is not kept.
type Cell = Arc<OnceCell<(u64, Sent)>>;

struct Slot {
    id: String,
    cell: Cell,
    /// The question this id was handed out to answer.
    asked: Option<Question>,
}

#[derive(Clone, Copy)]
struct Question {
    fingerprint: u64,
    /// Sends recorded before this one were what the question was about.
    covers: u64,
    at: Instant,
}

/// What a post says about the question its form id was handed out for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answered {
    No,
    TooSoon,
    /// Yes, about the sends recorded before this count.
    Yes(u64),
}

struct Unconfirmed {
    form: String,
    fingerprint: u64,
    /// Which send this is, counting from the start.
    number: u64,
    /// The earlier sends of the same words that its sender was asked about.
    covers: u64,
    /// Once the send is over, so that only its answer is missing: which one to end this was,
    /// counting from the start.
    over: Option<u64>,
}

/// Why a send did not get an answer about a task.
enum Stop {
    /// The same words may already have been handed over: the sends recorded before this count.
    Ask(u64),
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
    /// Each send whose answer no browser has shown: on its way, of unknown outcome, or sent
    /// and not yet acknowledged.
    unconfirmed: Vec<Unconfirmed>,
    recorded: u64,
    finished: u64,
    fingerprints: RandomState,
    /// Makes `issue` fail, which only a broken random source would otherwise do.
    #[cfg(test)]
    pub(crate) exhausted: bool,
    /// Makes a send panic once it is recorded.
    #[cfg(test)]
    pub(crate) panics: bool,
}

impl Forms {
    pub fn issue(&mut self) -> std::io::Result<String> {
        self.issue_for(None)
    }

    fn issue_for(&mut self, asked: Option<Question>) -> std::io::Result<String> {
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
            asked,
        });
        Ok(id)
    }

    #[cfg(test)]
    pub(crate) fn issued(&self) -> usize {
        self.slots.len()
    }

    /// The form's cell, and whether this post answers the question asked about these words.
    /// Any post spends the question, so changed words start afresh.
    fn open(&mut self, id: &str, fingerprint: u64) -> Option<(Cell, Answered)> {
        let slot = self.slots.iter_mut().find(|slot| slot.id == id)?;
        let answered = match slot.asked.take() {
            Some(asked) if asked.fingerprint == fingerprint => {
                if asked.at.elapsed() < READ_TIME {
                    Answered::TooSoon
                } else {
                    Answered::Yes(asked.covers)
                }
            }
            _ => Answered::No,
        };
        Some((slot.cell.clone(), answered))
    }

    /// The words this form is sending, or sent without anyone seeing the answer.
    fn sending(&self, id: &str) -> Option<u64> {
        self.unconfirmed
            .iter()
            .find(|send| send.form == id)
            .map(|send| send.fingerprint)
    }

    /// Records a send that is about to go to the daemon, or says why it must not.
    fn begin(&mut self, id: &str, fingerprint: u64, answered: Answered) -> Result<(), Stop> {
        let covers = match answered {
            Answered::Yes(covers) => covers,
            // A question asked too soon to have been read is asked again, whatever has
            // been acknowledged since.
            Answered::TooSoon => return Err(Stop::Ask(self.recorded)),
            Answered::No => {
                if self
                    .unconfirmed
                    .iter()
                    .any(|send| send.fingerprint == fingerprint)
                {
                    return Err(Stop::Ask(self.recorded));
                }
                0
            }
        };
        if self.unconfirmed.len() >= MAX_UNCONFIRMED {
            return Err(Stop::Full);
        }
        self.unconfirmed.push(Unconfirmed {
            form: id.to_owned(),
            fingerprint,
            number: self.recorded,
            covers,
            over: None,
        });
        self.recorded += 1;
        #[cfg(test)]
        assert!(!self.panics, "the send task fails after recording");
        Ok(())
    }

    /// The send is over and the daemon may have taken it.
    fn finish(&mut self, id: &str) {
        for send in self.unconfirmed.iter_mut().filter(|send| send.form == id) {
            if send.over.is_none() {
                send.over = Some(self.finished);
                self.finished += 1;
            }
        }
    }

    /// How many sends are over with their answer unseen, and the number that bounds them.
    pub(crate) fn unseen(&self) -> (usize, u64) {
        let over = self.unconfirmed.iter().filter(|send| send.over.is_some());
        (over.count(), self.finished)
    }

    /// Forgets, at the owner's request, the unseen sends that ended before `upto`: the ones
    /// the page counted. Nothing is sent, and a send that was still on its way then is kept,
    /// even if it has ended since.
    fn forget(&mut self, upto: u64) -> usize {
        let before = self.unconfirmed.len();
        self.unconfirmed
            .retain(|send| send.over.is_none_or(|ended| ended >= upto));
        before - self.unconfirmed.len()
    }

    /// The daemon did not take this send.
    fn refused(&mut self, id: &str) {
        self.unconfirmed.retain(|send| send.form != id);
    }

    /// A browser showed the answer to this form. The sends its sender had been asked about
    /// are settled with it; any made since then are not.
    fn acknowledge(&mut self, id: &str) {
        let Some(at) = self.unconfirmed.iter().position(|send| send.form == id) else {
            return;
        };
        let shown = self.unconfirmed.remove(at);
        self.unconfirmed
            .retain(|send| !(send.number < shown.covers && send.fingerprint == shown.fingerprint));
    }
}

#[derive(Deserialize)]
pub(crate) struct SendForm {
    csrf: String,
    form: String,
    agent: String,
    prompt: String,
    /// The room the form is in.
    room: Option<String>,
}

pub(crate) async fn send(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Form(input): Form<SendForm>,
) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let prompt = input.prompt.replace("\r\n", "\n");
    if prompt.trim().is_empty() {
        return views::send_failed(
            views::said(lang, "보낼 내용을 적어 줘.", "Enter a task to send."),
            None,
        )
        .into_response();
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return views::send_failed(
            views::said(
                lang,
                "내용이 너무 길어. 10만 자 아래로 줄여 줘.",
                "Too long. Shorten the task to 100,000 characters or fewer.",
            ),
            None,
        )
        .into_response();
    }
    let (opened, fingerprint) = {
        let mut forms = lock(&app);
        let fingerprint = forms.fingerprints.hash_one((&input.agent, &prompt));
        (forms.open(&input.form, fingerprint), fingerprint)
    };
    let Some((cell, answered)) = opened else {
        return match lock(&app).issue() {
            Ok(fresh) => views::send_failed(
                views::said(lang, "이 화면은 오래됐어. 작업 목록에 없는지 확인하고 다시 눌러 줘.", "This form is out of date. Check that the task isn't in the task list before pressing Send again."),
                Some(&fresh),
            )
            .into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    };
    // Other words than the ones this form is still sending: they have not gone anywhere, and
    // waiting for the first send would only end in an unclear answer.
    let other_words = lock(&app)
        .sending(&input.form)
        .is_some_and(|words| words != fingerprint);
    if other_words && !cell.initialized() {
        let fresh = lock(&app).issue().ok();
        let why = not_sent(lang, &app.secrets.base, Sent::Unknown);
        return views::send_failed(why, fresh.as_deref()).into_response();
    }
    // Spawned: a browser that goes away must not leave a half-sent task to be sent again.
    let sender = app.clone();
    let (agent, form, room) = (input.agent, input.form.clone(), input.room);
    let outcome = tokio::spawn(async move {
        let mut repeated = true;
        let filled = cell
            .get_or_try_init(|| {
                repeated = false;
                async {
                    lock(&sender).begin(&form, fingerprint, answered)?;
                    let options = AskOptions {
                        room_id: room.as_deref(),
                        ..Default::default()
                    };
                    match sender.client.ask_with(&agent, &prompt, options).await {
                        Ok(_) => {
                            lock(&sender).finish(&form);
                            Ok((fingerprint, Sent::Yes))
                        }
                        // Certainly no task was recorded: the same form may be sent again.
                        Err(err) if !err.is_outcome_unknown() => {
                            lock(&sender).refused(&form);
                            Err(Stop::Daemon(err))
                        }
                        Err(_) => {
                            lock(&sender).finish(&form);
                            Ok((fingerprint, Sent::Unknown))
                        }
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
                views::sent(
                    lang,
                    &app.secrets,
                    sent,
                    &input.form,
                    fresh.as_deref(),
                    repeated,
                )
            } else {
                // Edited after a lost answer: the box keeps the text that was not sent.
                let shown = (sent == Sent::Yes).then(|| views::seen(&app.secrets, &input.form));
                let answer =
                    views::send_failed(not_sent(lang, &app.secrets.base, sent), fresh.as_deref());
                html! { (answer) @if let Some(shown) = shown { (shown) } }.into_response()
            }
        }
        Ok(Err(Stop::Ask(covers))) => {
            let question = Question {
                fingerprint,
                covers,
                at: Instant::now(),
            };
            let confirm = lock(&app).issue_for(Some(question)).ok();
            views::question(lang, &app.secrets.base, confirm.as_deref()).into_response()
        }
        Ok(Err(Stop::Full)) => views::full(lang, &app.secrets.base).into_response(),
        Ok(Err(Stop::Daemon(Error::DaemonUnavailable(_)))) => views::send_while_off(lang),
        Ok(Err(Stop::Daemon(err @ Error::Connect(_)))) => {
            views::send_unconnected(lang, &err.to_string()).into_response()
        }
        Ok(Err(Stop::Daemon(Error::RequestTooLarge(_)))) => views::send_failed(
            views::said(
                lang,
                "내용이 너무 길어서 못 보냈어. 줄여서 다시 눌러 줘.",
                "Not sent. The task is too long. Shorten it and press Send again.",
            ),
            None,
        )
        .into_response(),
        Ok(Err(Stop::Daemon(err))) => views::send_refused(lang, &err.to_string()).into_response(),
        // The task may have gone before the failure.
        Err(_) => {
            lock(&app).finish(&input.form);
            let fresh = lock(&app).issue().ok();
            views::sent(
                lang,
                &app.secrets,
                Sent::Unknown,
                &input.form,
                fresh.as_deref(),
                false,
            )
        }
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

fn not_sent(lang: Lang, base: &str, first: Sent) -> Html {
    match first {
        Sent::Yes => {
            views::said(lang, "앞의 글은 이미 보냈어. 지금 글은 안 보냈어. 확인하고 다시 눌러 줘.", "The previous task was sent. The current task was not sent. Check it and press Send again.")
        }
        Sent::Unknown => views::check_the_list(
            lang,
            base,
            lang.bound("앞의 글은 보냈는지 확인하지 못했고, 지금 글은 안 보냈어. ", "Could not confirm whether the previous task was sent. The current task was not sent. "),
        ),
    }
}

pub(crate) fn lock(app: &App) -> std::sync::MutexGuard<'_, Forms> {
    app.forms.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: u64 = 7;

    fn ask(forms: &mut Forms, form: &str, answered: Answered) -> String {
        let Err(Stop::Ask(covers)) = forms.begin(form, WORDS, answered) else {
            panic!("expected a question");
        };
        forms
            .issue_for(Some(Question {
                fingerprint: WORDS,
                covers,
                at: Instant::now(),
            }))
            .unwrap()
    }

    /// Presses the confirming id once it has been on screen for `after`.
    async fn confirm(forms: &mut Forms, question: &str, after: Duration) -> Answered {
        tokio::time::advance(after).await;
        forms.open(question, WORDS).unwrap().1
    }

    fn pending(forms: &Forms) -> Vec<&str> {
        forms.unconfirmed.iter().map(|send| &*send.form).collect()
    }

    /// One send nobody has seen the answer to, and a question about it for `tabs` tabs.
    fn asked(tabs: usize) -> (Forms, Vec<String>) {
        let mut forms = Forms::default();
        assert!(forms.begin("first", WORDS, Answered::No).is_ok());
        let questions = (0..tabs)
            .map(|_| ask(&mut forms, "other", Answered::No))
            .collect();
        (forms, questions)
    }

    #[tokio::test(start_paused = true)]
    async fn a_confirmation_needs_a_second_to_read_the_question() {
        let (mut forms, mut questions) = asked(1);
        let mut question = questions.remove(0);
        let almost = READ_TIME - Duration::from_millis(1);
        // Clicking on and on never gets through: each question starts its own second.
        for _ in 0..5 {
            let answered = confirm(&mut forms, &question, almost).await;
            assert_eq!(answered, Answered::TooSoon);
            question = ask(&mut forms, &question, answered);
        }
        assert_eq!(pending(&forms), ["first"]);
        let answered = confirm(&mut forms, &question, READ_TIME).await;
        assert!(forms.begin(&question, WORDS, answered).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_hasty_confirmation_is_asked_again_even_after_an_acknowledgement() {
        let (mut forms, questions) = asked(1);
        forms.acknowledge("first");
        let answered = confirm(&mut forms, &questions[0], Duration::ZERO).await;
        assert!(matches!(
            forms.begin(&questions[0], WORDS, answered),
            Err(Stop::Ask(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn one_confirmed_send_does_not_settle_another_confirmed_since_the_question() {
        let (mut forms, questions) = asked(2);
        for question in &questions {
            let answered = confirm(&mut forms, question, READ_TIME).await;
            assert!(forms.begin(question, WORDS, answered).is_ok());
        }
        // The second tab's send is shown; the first tab's stays unknown, the original is settled.
        forms.acknowledge(&questions[1]);
        assert_eq!(pending(&forms), [&*questions[0]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_acknowledgement_of_the_first_send_keeps_the_confirmed_one() {
        let (mut forms, questions) = asked(1);
        let answered = confirm(&mut forms, &questions[0], READ_TIME).await;
        assert!(forms.begin(&questions[0], WORDS, answered).is_ok());
        forms.acknowledge("first");
        assert_eq!(pending(&forms), [&*questions[0]]);
    }

    #[test]
    fn forgetting_keeps_a_send_that_is_still_on_its_way() {
        let mut forms = Forms::default();
        assert!(forms.begin("over", WORDS, Answered::No).is_ok());
        forms.finish("over");
        assert!(forms.begin("flying", WORDS + 1, Answered::No).is_ok());
        assert_eq!(forms.forget(forms.unseen().1), 1);
        assert_eq!(pending(&forms), ["flying"]);
    }
}
