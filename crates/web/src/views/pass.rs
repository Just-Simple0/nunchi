//! Passing a reply on: choose who gets it, read the exact text, send it. Works without the
//! page script.

use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::{AgentInfo, Task, TaskState};
use nunchi_core::relay::{Language, Passed, message};
use nunchi_core::text::ExternalText;

use super::composer::{check_the_list, full, none_sent, question, results, said, seen};
use super::layout::{Section, frame, nav, shell};
use super::{IdQuery, empty, query_value, rooms, unavailable};
use crate::auth::{random, same};
use crate::data::{self, Unavailable};
use crate::send::{
    Answer, MAX_PROMPT_CHARS, Press, Relayed, Sent, add_receiver, issue_shown, line_feeds, press,
};
use crate::{App, Lang};

/// Room for a note and a text of `MAX_PROMPT_CHARS` each, whatever they are written in.
pub(crate) const MAX_PASS_FORM_BYTES: usize = 3 << 20;
/// How long the menu may take on a page that says what was sent. The sends had their time
/// before it, and what came of them must still reach the browser.
const MENU_WITHIN: Duration = Duration::from_secs(3);

/// The way from a reply to its form.
pub(super) fn link(lang: Lang, base: &str, id: &str, task_id: &str) -> Html {
    html! {
        a class="pass-on" id=(id) href={ (base) "/pass?id=" (query_value(task_id)) } { (lang.t("넘기기", "Pass on")) }
    }
}

fn title(lang: Lang) -> &'static str {
    lang.t("답 넘기기", "Pass on a reply")
}

/// The task whose reply is passed on, and who may get it.
struct Source {
    task: Task,
    reply: ExternalText,
    agents: Vec<AgentInfo>,
}

/// Why a reply cannot be passed on now.
enum Barrier {
    Rule(String),
    /// The room with this id is archived.
    Archived(String),
    Unread(Unavailable),
}

impl<E: Into<Unavailable>> From<E> for Barrier {
    fn from(err: E) -> Self {
        Self::Unread(err.into())
    }
}

/// Only what is stored as the final reply is ever read here, so nothing else of a task can
/// be passed on.
async fn read(lang: Lang, app: &App, id: &str) -> Result<Source, Barrier> {
    let rule = |ko, en| Barrier::Rule(lang.bound(ko, en));
    let Some(task) = data::task(&app.client, id).await? else {
        return Err(rule("그런 작업이 없어.", "Task not found."));
    };
    let reply = match (task.state, &task.result) {
        (TaskState::Completed, Some(reply)) => reply.clone(),
        _ => {
            return Err(rule(
                "완료된 작업의 마지막 답만 넘길 수 있어.",
                "Only the final reply of a completed task can be passed on.",
            ));
        }
    };
    let mut agents = app.client.agents().await?;
    if let Some(room) = &task.room {
        match data::room(&app.client, &room.id).await? {
            Some(room) if room.archived_ms.is_none() => agents = rooms::members(agents, &room),
            _ => return Err(Barrier::Archived(room.id.clone())),
        }
    }
    Ok(Source {
        task,
        reply,
        agents,
    })
}

/// What the form holds, as it was posted.
#[derive(Default)]
struct Draft {
    step: String,
    form: String,
    room: Option<String>,
    agents: Vec<String>,
    note: String,
    text: ExternalText,
    /// Why these agents cannot be taken, in both languages.
    refused: Option<(&'static str, &'static str)>,
}

impl Draft {
    /// The posted fields, unless the session token is wrong.
    fn posted(app: &App, fields: Vec<(String, String)>) -> Option<Self> {
        let mut draft = Self::default();
        let mut allowed = false;
        for (field, value) in fields {
            match field.as_str() {
                "csrf" => allowed = same(&app.secrets.csrf, &value),
                "step" => draft.step = value,
                "form" => draft.form = value,
                "room" => draft.room = Some(value),
                "agent" => {
                    let taken = add_receiver(&mut draft.agents, value);
                    draft.refused = draft.refused.or(taken.err());
                }
                "note" => draft.note = line_feeds(&value),
                "text" => draft.text = line_feeds(&value).into(),
                _ => {}
            }
        }
        allowed.then_some(draft)
    }
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    match read(lang, &app, &query.id).await {
        Ok(source) => choose(lang, &app, &source, &Draft::default(), None).await,
        Err(why) => barred(lang, &app, &query.id, None, why).await,
    }
    .into_response()
}

pub(crate) async fn act(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let Some(mut draft) = Draft::posted(&app, fields) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let mut problem = None;
    if draft.step == "send" && draft.refused.is_none() {
        let pressed = Press {
            form: std::mem::take(&mut draft.form),
            agents: draft.agents.clone(),
            room: draft.room.take(),
            text: std::mem::take(&mut draft.text),
            relayed: Some(Relayed {
                source: query.id.clone(),
                note: draft.note.clone(),
            }),
            run: None,
        };
        if let Some(answer) = deliver(lang, &app, pressed).await {
            return answer;
        }
        problem = Some(html! {
            div class="notice error" role="alert" {
                (check_the_list(lang, &app.secrets.base, lang.bound(
                    "미리 본 글과 다르거나 오래돼서 이번에는 안 보냈어. 아래 글을 다시 읽고 보내. 전에 보냈을 수도 있으면 ",
                    "Not sent this time: this is not the text you previewed, or the preview is out of date. Read the text below again before sending. If it may have been sent before: ",
                )))
            }
        });
    }
    let source = match read(lang, &app, &query.id).await {
        Ok(source) => source,
        Err(why) => return refused(barred(lang, &app, &query.id, Some(&draft), why).await),
    };
    if draft.step == "edit" {
        return choose(lang, &app, &source, &draft, None)
            .await
            .into_response();
    }
    preview(lang, &app, &source, &draft, problem).await
}

fn refused(page: Html) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, page).into_response()
}

fn section(room: Option<&str>) -> Section<'_> {
    room.map_or(Section::Tasks, Section::Room)
}

/// Says why nothing can be passed on, with what was typed so far kept in a way to try again.
async fn barred(lang: Lang, app: &App, id: &str, draft: Option<&Draft>, why: Barrier) -> Html {
    let base = &app.secrets.base;
    let body = match why {
        Barrier::Rule(why) => empty(
            why,
            Some((
                format!("{base}/task?id={}", query_value(id)),
                lang.t("작업 보기", "View task"),
            )),
        ),
        Barrier::Archived(room) => empty(
            lang.bound(
                "보관한 방의 답이야. 방을 되돌린 뒤에 넘길 수 있어.",
                "This reply is in an archived room. Restore the room before passing it on.",
            ),
            Some((
                format!("{base}/room?id={}", query_value(&room)),
                lang.t("방 보기", "View room"),
            )),
        ),
        Barrier::Unread(why) => html! {
            (unavailable(lang, &why))
            @if let Some(draft) = draft {
                form method="post" action={ (base) "/pass?id=" (query_value(id)) } {
                    (hidden(app, &draft.agents, &draft.note))
                    button type="submit" name="step" value="edit" { (lang.t("다시 불러오기", "Try again")) }
                }
            } @else {
                a class="more" href={ (base) "/pass?id=" (query_value(id)) } { (lang.t("다시 불러오기", "Try again")) }
            }
        },
    };
    shell(lang, app, Section::Tasks, title(lang), body).await
}

fn hidden(app: &App, agents: &[String], note: &str) -> Html {
    html! {
        input type="hidden" name="csrf" value=(app.secrets.csrf);
        input type="hidden" name="note" value=(note);
        @for agent in agents { input type="hidden" name="agent" value=(agent); }
    }
}

/// Step 1: who gets the reply, and what to say with it. Nobody is ticked for the reader; only
/// `Edit` on the preview brings their own choice back.
async fn choose(
    lang: Lang,
    app: &App,
    source: &Source,
    draft: &Draft,
    problem: Option<Html>,
) -> Html {
    let base = &app.secrets.base;
    let task = &source.task;
    let kept = |agent: &AgentInfo| draft.step == "edit" && draft.agents.contains(&agent.id);
    let body = html! {
        @if let Some(problem) = problem { (problem) }
        p { (lang.bound("다음 화면에서 보낼 글을 그대로 보여 주고, 거기서 눌러야 보내.",
            "The next page shows the exact text. Nothing is sent until you press Send there.")) }
        dl class="facts" {
            (written_by(lang, base, &task.id, &task.agent))
            @if let Some(room) = &task.room {
                dt { (lang.t("방", "Room")) } dd { (room.name) }
            }
        }
        form class="room-form" method="post" action={ (base) "/pass?id=" (query_value(&task.id)) } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            fieldset {
                legend { (lang.t("받을 비서", "Send to")) }
                p class="hint" { (lang.bound("하나 이상 골라. 답을 쓴 비서도 고를 수 있어.", "Choose one or more. You can include the one that wrote it.")) }
                @if source.agents.is_empty() {
                    p class="warn-text" { (lang.bound("고를 비서가 없어. 데몬 설정을 확인해.", "No assistants available. Check the daemon settings.")) }
                }
                @for agent in &source.agents {
                    label class="choice" {
                        input type="checkbox" id={ "pass-to-" (query_value(&agent.id)) } name="agent" value=(agent.id) autocomplete="off" checked[kept(agent)];
                        span { (agent.id) }
                    }
                }
            }
            div class="field" {
                label for="pass-note" { (lang.t("덧붙일 말 (선택)", "Note (optional)")) }
                textarea id="pass-note" name="note" rows="3" placeholder=(lang.t("예: 이 일정에서 빠진 게 있는지 봐 줘", "e.g. Check this schedule for anything missing")) { (draft.note) }
            }
            button type="submit" name="step" value="preview" { (lang.t("미리 보기", "Preview")) }
        }
    };
    let room = task.room.as_ref().map(|room| room.id.as_str());
    shell(lang, app, section(room), title(lang), body).await
}

fn written_by(lang: Lang, base: &str, task_id: &str, agent: &str) -> Html {
    html! {
        dt { (lang.t("넘길 답", "Reply")) }
        dd { a id="pass-source" href={ (base) "/task?id=" (query_value(task_id)) } { (reply_of(lang, agent)) } }
    }
}

/// How a link to a task names it by its reply.
pub(super) fn reply_of(lang: Lang, agent: &str) -> String {
    match lang {
        Lang::Ko => format!("{agent}의 답"),
        Lang::En => format!("{agent}'s reply"),
    }
}

/// Step 2: a text composed anew, to be sent as it is shown or not at all.
async fn preview(
    lang: Lang,
    app: &App,
    source: &Source,
    draft: &Draft,
    problem: Option<Html>,
) -> Response {
    let failed = problem.is_some();
    let back = async |why: String| {
        let why = html! { p class="notice error" role="alert" { (why) } };
        refused(choose(lang, app, source, draft, Some(why)).await)
    };
    if let Some((ko, en)) = draft.refused {
        return back(lang.bound(ko, en)).await;
    }
    if draft.agents.is_empty() {
        return back(lang.bound("받을 비서를 골라 줘.", "Choose at least one assistant.")).await;
    }
    let offered = |id: &String| source.agents.iter().any(|agent| agent.id == *id);
    if !draft.agents.iter().all(offered) {
        return back(lang.bound(
            "고른 비서 중에 지금 여기서 보낼 수 없는 비서가 있어. 다시 골라 줘.",
            "An assistant you chose is not available here now. Choose again.",
        ))
        .await;
    }
    let language = Language::from(lang);
    let passed = Passed {
        note: &draft.note,
        author: &source.task.agent,
        reply: source.reply.raw(),
    };
    let nonce = || random().map(|hex| hex[..16].to_owned());
    let Ok(text) = message(language, passed, nonce) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let length = text.chars().count();
    if length > MAX_PROMPT_CHARS {
        return back(match lang {
            Lang::Ko => lang.bound(
                &format!("다 합치면 {length}자라서 못 보내. {MAX_PROMPT_CHARS}자까지 보낼 수 있고, 글은 자르지 않아."),
                "",
            ),
            Lang::En => format!(
                "Too long to send: {length} characters in all. The limit is {MAX_PROMPT_CHARS}, and nothing is cut to fit."
            ),
        })
        .await;
    }
    let ready = Press {
        form: String::new(),
        agents: draft.agents.clone(),
        room: source.task.room.as_ref().map(|room| room.id.clone()),
        text: text.into(),
        relayed: Some(Relayed {
            source: source.task.id.clone(),
            note: draft.note.clone(),
        }),
        run: None,
    };
    let Ok(form) = issue_shown(app, &ready) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let body = html! {
        @if let Some(problem) = problem { (problem) }
        (exactly(lang, app, &ready, &form, Some(&source.task.agent), &source.agents))
    };
    let page = shell(lang, app, section(ready.room.as_deref()), title(lang), body).await;
    match failed {
        true => refused(page),
        false => page.into_response(),
    }
}

/// The text of `press` as it will be sent, who gets it, and the button that sends it.
/// `author` where the page does not go on from an earlier preview that named it.
fn exactly(
    lang: Lang,
    app: &App,
    press: &Press,
    form: &str,
    author: Option<&str>,
    agents: &[AgentInfo],
) -> Html {
    let (source, note) = match &press.relayed {
        Some(relayed) => (relayed.source.as_str(), relayed.note.as_str()),
        None => ("", ""),
    };
    html! {
        dl class="facts" {
            @if let Some(author) = author { (written_by(lang, &app.secrets.base, source, author)) }
            dt { (lang.t("받을 비서", "Send to")) }
            dd id="pass-to" { (press.agents.join(", ")) }
        }
        p class="notice" {
            @if data::all_local(agents, &press.agents) {
                (lang.bound("아래 글이 한 글자도 바뀌지 않고, 고른 비서에게 전달돼. 고른 비서는 이 컴퓨터 안에서만 동작해.",
                    "The text below is sent exactly as shown to the assistants you chose. They run only on this computer."))
            } @else {
                (lang.bound("아래 글이 한 글자도 바뀌지 않고, 고른 비서를 만든 회사로 보내져.",
                    "The text below is sent exactly as shown to the company behind each assistant you chose."))
            }
        }
        h2 { (lang.t("보낼 글", "Text to send")) }
        div id="pass-text" class="text block" { (press.text.shown()) }
        form class="actions pass-send" id="pass-send" method="post" action={ (app.secrets.base) "/pass?id=" (query_value(source)) } {
            (hidden(app, &press.agents, note))
            input type="hidden" name="form" value=(form);
            @if let Some(room) = &press.room { input type="hidden" name="room" value=(room); }
            input type="hidden" name="text" value=(press.text.raw());
            button type="submit" name="step" value="send" { (lang.t("보내기", "Send")) }
            button type="submit" name="step" value="edit" class="quiet" { (lang.t("고치기", "Edit")) }
        }
    }
}

/// Sends the previewed text and says how it went. `None` when this is not the preview its
/// form id came with, or that is no longer known, and nothing went.
async fn deliver(lang: Lang, app: &Arc<App>, pressed: Press) -> Option<Response> {
    let base = &app.secrets.base;
    let mut left = pressed.clone();
    let form = pressed.form.clone();
    let answer = press(app, pressed).await;
    if matches!(answer, Answer::Stale | Answer::Used(_)) {
        return None;
    }
    // Before the question gets its id, whose time to read runs from then on.
    let at = left.room.clone();
    let at = section(at.as_deref());
    let menu = tokio::time::timeout(MENU_WITHIN, nav(lang, app, at))
        .await
        .unwrap_or_default();
    let mut confirm = None;
    let said = match answer {
        Answer::Stale | Answer::Used(_) => return None,
        Answer::Done {
            results: went,
            repeated,
        } => {
            left.agents = went
                .iter()
                .filter(|(_, sent)| matches!(sent, Sent::No(_)))
                .map(|(agent, _)| agent.clone())
                .collect();
            let shown = went.iter().any(|(_, sent)| matches!(sent, Sent::Yes(_)));
            html! {
                div id="pass-result" role="status" {
                    @if repeated {
                        p data-repeat { (said(lang, "아까 누른 결과야. 새로 보내지 않았어.", "This is the earlier result. Nothing new was sent.")) }
                    }
                    (results(lang, base, &went))
                }
                @if shown { (seen(&app.secrets, &form)) }
                @if left.agents.is_empty() { (back(lang, base, &left)) }
                @else { h2 { (lang.t("못 받은 비서에게 다시 보내기", "Send again to the ones that did not get it")) } }
            }
        }
        Answer::Refused(went) => {
            let stop = rooms::run::offer_stop(lang, base, left.room.as_deref(), &went);
            notice("notice", html! { (none_sent(lang, base, &went)) (stop) })
        }
        Answer::Full => notice("notice", full(lang, base)),
        Answer::Ask(asked) => {
            let Some(id) = asked.confirm(app) else {
                return Some(StatusCode::INTERNAL_SERVER_ERROR.into_response());
            };
            let named = if left.agents.len() > 1 {
                &asked.about[..]
            } else {
                &[]
            };
            confirm = Some(id);
            notice("notice warn", question(lang, base, named, None))
        }
    };
    let again = match (left.agents.is_empty(), confirm) {
        (true, _) => None,
        (false, Some(id)) => Some(id),
        (false, None) => issue_shown(app, &left).ok(),
    };
    let body = html! {
        (said)
        @if let Some(form) = &again { (exactly(lang, app, &left, form, None, &menu.agents)) }
    };
    let page = frame(lang, app, at, title(lang), menu.markup, body);
    Some(page.into_response())
}

fn notice(class: &str, what: Html) -> Html {
    html! { div class=(class) role="alert" id="pass-result" { (what) } }
}

fn back(lang: Lang, base: &str, press: &Press) -> Html {
    html! {
        @if let Some(room) = &press.room {
            a class="more" href={ (base) "/room?id=" (query_value(room)) } { (lang.t("방으로 돌아가기", "Back to the room")) }
        } @else if let Some(relayed) = &press.relayed {
            a class="more" href={ (base) "/task?id=" (query_value(&relayed.source)) } { (lang.t("원래 작업으로 돌아가기", "Back to the original task")) }
        }
    }
}
