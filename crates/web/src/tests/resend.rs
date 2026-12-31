//! The same text to the same agent is not handed over again without being asked for twice,
//! until a browser has shown the answer to the first time.

use std::path::Path;
use std::time::Duration;

use reqwest::{Response, header};

use super::harness::{Daemon, Web, answering, freeze, leap, outlast, unanswering};
use super::requests::fake_daemon;
use super::several::only_the_script_says_it_was_seen;
use crate::send::MAX_UNCONFIRMED;

/// What one answer to the form says, as a browser would act on it.
struct Answer {
    status: u16,
    body: String,
    /// The box is cleared.
    sent: bool,
}

impl Answer {
    async fn of(response: Response) -> Self {
        Self {
            status: response.status().as_u16(),
            sent: response.headers().contains_key("hx-trigger"),
            body: response.text().await.unwrap(),
        }
    }

    fn attribute(&self, name: &str) -> Option<String> {
        let start = self.body.find(name)? + name.len();
        Some(self.body[start..start + 64].to_owned())
    }

    /// The form id the browser confirms having seen the answer for.
    fn acknowledges(&self) -> Option<String> {
        self.attribute(r#"data-ack=""#)
    }

    /// The form id for the next press.
    fn next(&self) -> String {
        self.attribute(r#"id="form-id" value=""#).unwrap()
    }

    fn asks(&self) -> bool {
        self.body.contains("data-question")
    }
}

fn issue(web: &Web) -> String {
    let mut forms = web.app.forms.lock().unwrap_or_else(|err| err.into_inner());
    forms.issue().unwrap()
}

async fn press(web: &Web, form: &str, agent: &str, prompt: &str) -> Answer {
    Answer::of(web.send(form, agent, prompt).await).await
}

/// Presses on a form of its own, as a new page or another tab does.
async fn elsewhere(web: &Web, agent: &str, prompt: &str) -> Answer {
    press(web, &issue(web), agent, prompt).await
}

async fn acknowledge(web: &Web, form: &str) -> u16 {
    let csrf = web.app.secrets.csrf.clone();
    web.http
        .post(format!("{}{}/ack", web.url, web.app.secrets.base))
        .header(header::COOKIE, web.cookie())
        .header(header::ORIGIN, &web.url)
        .form(&[("csrf", csrf.as_str()), ("form", form)])
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// Lets the question be on screen long enough to be answered.
fn read_the_question() {
    leap(Duration::from_secs(1));
}

async fn start() -> (Daemon, Web) {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    (daemon, web)
}

/// A dashboard whose daemon drops the connection after every send.
async fn start_unknown() -> (
    tempfile::TempDir,
    Web,
    tokio::sync::mpsc::UnboundedReceiver<()>,
) {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("mute.sock");
    let (asked, release) = fake_daemon(&socket, None);
    release.send(true).unwrap();
    let web = Web::start(socket).await;
    web.log_in().await;
    (home, web, asked)
}

fn count(asked: &mut tokio::sync::mpsc::UnboundedReceiver<()>) -> usize {
    std::iter::from_fn(|| asked.try_recv().ok()).count()
}

#[tokio::test]
async fn without_the_script_only_the_confirming_form_sends_again_after_a_second() {
    for lang in [crate::Lang::Ko, crate::Lang::En] {
        let (daemon, web) = super::rooms::start(lang).await;
        let prompt = "a \"quote\" & <button>\nnext";
        assert!(elsewhere(&web, "helper", prompt).await.sent);
        let fragment = web
            .post_form(&[
                ("csrf", &web.app.secrets.csrf),
                ("form", &issue(&web)),
                ("agent", "helper"),
                ("prompt", prompt),
            ])
            .header("hx-request", "true")
            .send()
            .await
            .unwrap();
        let fragment = Answer::of(fragment).await;
        assert!(fragment.asks() && fragment.body.contains("hx-swap-oob"));
        assert!(!fragment.body.contains("<form"));
        let post = |body: &str| {
            let (_, form) = body.split_once("<form ").unwrap();
            assert!(form.contains(&format!(
                r#"method="post" action="{}/send""#,
                web.app.secrets.base
            )));
            assert!(form.contains(lang.t("그래도 맡기기", "Send anyway")));
            assert!(!form.contains("<button>") && !form.contains("<script"));
            let fields = super::relay::hidden(form);
            let fields: Vec<_> = fields
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            web.post_form(&fields).send()
        };
        let still = freeze();
        let question = elsewhere(&web, "helper", prompt).await;
        let early = Answer::of(post(&question.body).await.unwrap()).await;
        assert!(early.asks() && !early.sent);
        assert_eq!(daemon.tasks().await.len(), 1);
        drop(still);
        read_the_question();
        let sent = Answer::of(post(&early.body).await.unwrap()).await;
        assert!(sent.sent && !sent.asks());
        assert!(
            Answer::of(post(&early.body).await.unwrap())
                .await
                .body
                .contains("data-repeat")
        );
        let tasks = daemon.tasks().await;
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].preview, prompt);
    }
}

#[tokio::test]
async fn the_same_text_from_another_form_is_asked_about_first() {
    let (daemon, web) = start().await;
    assert!(elsewhere(&web, "helper", "once").await.sent);
    let question = elsewhere(&web, "helper", "once").await;
    assert!(question.asks() && !question.sent);
    assert!(question.body.contains("/tasks"), "{}", question.body);
    assert_eq!(daemon.tasks().await.len(), 1);
    read_the_question();
    let confirmed = press(&web, &question.next(), "helper", "once").await;
    assert!(confirmed.sent && !confirmed.asks());
    assert_eq!(daemon.tasks().await.len(), 2);
}

#[tokio::test]
async fn an_acknowledged_send_can_be_repeated_at_once() {
    let (daemon, web) = start().await;
    let first = elsewhere(&web, "helper", "once").await;
    only_the_script_says_it_was_seen(&first.body);
    assert_eq!(acknowledge(&web, &first.acknowledges().unwrap()).await, 204);
    assert!(elsewhere(&web, "helper", "once").await.sent);
    assert_eq!(daemon.tasks().await.len(), 2);
    // That answer was never acknowledged: one question, not a duplicate.
    assert!(elsewhere(&web, "helper", "once").await.asks());
    assert_eq!(daemon.tasks().await.len(), 2);
}

#[tokio::test]
async fn acknowledging_the_confirmed_send_also_settles_what_it_asked_about() {
    let (daemon, web) = start().await;
    elsewhere(&web, "helper", "once").await;
    let question = elsewhere(&web, "helper", "once").await;
    read_the_question();
    let confirmed = press(&web, &question.next(), "helper", "once").await;
    acknowledge(&web, &confirmed.acknowledges().unwrap()).await;
    assert!(elsewhere(&web, "helper", "once").await.sent);
    assert_eq!(daemon.tasks().await.len(), 3);
}

#[tokio::test]
async fn an_acknowledgement_needs_the_session_the_origin_and_the_token() {
    let (_daemon, web) = start().await;
    let form = elsewhere(&web, "helper", "once")
        .await
        .acknowledges()
        .unwrap();
    let url = format!("{}{}/ack", web.url, web.app.secrets.base);
    let csrf = web.app.secrets.csrf.clone();
    let good = [("csrf", csrf.as_str()), ("form", form.as_str())];
    let bad = [("csrf", "x"), ("form", form.as_str())];
    let origin = || web.http.post(&url).header(header::ORIGIN, &web.url);
    for request in [
        origin().form(&good),
        web.http
            .post(&url)
            .header(header::COOKIE, web.cookie())
            .form(&good),
        origin().header(header::COOKIE, web.cookie()).form(&bad),
    ] {
        assert!(!request.send().await.unwrap().status().is_success());
    }
    assert!(elsewhere(&web, "helper", "once").await.asks());
}

#[tokio::test]
async fn pressing_again_with_other_text_does_not_forget_the_first() {
    let (_home, web, mut asked) = start_unknown().await;
    let form = issue(&web);
    for prompt in [
        "first",
        "edited",
        "   ",
        &"a".repeat(100_001),
        "edited again",
    ] {
        let answer = press(&web, &form, "helper", prompt).await;
        assert!(answer.acknowledges().is_none(), "{}", answer.body);
    }
    assert!(elsewhere(&web, "helper", "first").await.asks());
    assert_eq!(count(&mut asked), 1);
}

#[tokio::test]
async fn an_unknown_outcome_is_asked_about_and_can_be_confirmed() {
    let (_home, web, mut asked) = start_unknown().await;
    let first = elsewhere(&web, "helper", "once").await;
    assert!(first.acknowledges().is_none() && !first.sent);
    let question = elsewhere(&web, "helper", "once").await;
    assert!(question.asks());
    assert_eq!(count(&mut asked), 1);
    read_the_question();
    assert!(!press(&web, &question.next(), "helper", "once").await.asks());
    assert_eq!(count(&mut asked), 1);
}

#[tokio::test]
async fn a_draft_in_another_tab_is_asked_about_while_the_first_is_on_its_way() {
    let daemon = Daemon::start().await;
    let reply = nunchi_core::ipc::Reply::Task(daemon.ask("helper", "a task to answer with").await);
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("slow.sock");
    let (mut asked, release) = fake_daemon(&socket, Some(serde_json::to_string(&reply).unwrap()));
    let web = Web::start(socket).await;
    web.log_in().await;
    let (first, waiting) = (issue(&web), issue(&web));
    let (sent, question) = tokio::join!(press(&web, &first, "helper", "once"), async {
        asked.recv().await.unwrap();
        let question = press(&web, &waiting, "helper", "once").await;
        release.send(true).unwrap();
        question
    });
    assert!(sent.sent && question.asks());
    assert_eq!(count(&mut asked), 0);
}

#[tokio::test]
async fn an_answer_that_never_came_in_time_is_asked_about() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("silent.sock");
    let mut asked = unanswering(&socket, |_| None);
    let web = Web::start(socket).await;
    web.log_in().await;
    let late = outlast(&mut asked, elsewhere(&web, "helper", "once")).await;
    assert_eq!(late.status, 504);
    assert!(elsewhere(&web, "helper", "once").await.asks());
}

#[tokio::test]
async fn a_refused_send_is_not_remembered() {
    let (mut daemon, web) = start().await;
    daemon.stop().await;
    assert!(!elsewhere(&web, "helper", "later").await.sent);
    daemon.restart().await;
    assert!(elsewhere(&web, "helper", "later").await.sent);
    for _ in 0..2 {
        assert!(!elsewhere(&web, "nobody", "later").await.asks());
    }
}

#[tokio::test]
async fn a_send_that_could_not_be_handed_over_is_not_remembered() {
    let (mut daemon, web) = start().await;
    daemon.stop().await;
    let socket = daemon.socket();
    for (prompt, other_version) in [("older daemon", true), ("no connection", false)] {
        if other_version {
            let reply = "{\"v\":2,\"body\":{\"type\":\"error\",\"data\":\"x\"}}\n";
            answering(&socket, reply);
        } else {
            // A plain file where the socket should be cannot be connected to.
            std::fs::write(&socket, "").unwrap();
        }
        for _ in 0..2 {
            let refused = elsewhere(&web, "helper", prompt).await;
            assert!(!refused.sent && !refused.asks(), "{}", refused.body);
            assert!(refused.body.contains("못\u{a0}보냈어"), "{}", refused.body);
        }
        std::fs::remove_file(&socket).unwrap();
        daemon.restart().await;
        assert!(elsewhere(&web, "helper", prompt).await.sent);
        daemon.stop().await;
    }
}

#[tokio::test]
async fn a_request_too_large_for_the_daemon_is_reported_as_too_long() {
    let (daemon, web) = start().await;
    // Fits the form, but each control character takes six bytes on the way to the daemon.
    let agent = "\u{1}".repeat(200_000);
    let _still = freeze();
    for _ in 0..2 {
        let refused = elsewhere(&web, &agent, "once").await;
        assert!(!refused.sent && !refused.asks(), "{}", refused.body);
        let body = refused.body.replace('\u{a0}', " ");
        assert!(
            body.contains("너무 길어서 못 보냈어") && !body.contains("데몬"),
            "{body}"
        );
    }
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn a_cut_answer_is_asked_about() {
    for reply in ["", "{\"v\":3,\"body\":{\"ty"] {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("cut.sock");
        answering(&socket, reply);
        let web = Web::start(socket).await;
        web.log_in().await;
        assert!(!elsewhere(&web, "helper", "once").await.sent);
        assert!(elsewhere(&web, "helper", "once").await.asks(), "{reply:?}");
    }
}

#[tokio::test]
async fn a_confirmation_makes_one_task_and_the_same_form_repeats_it() {
    let (daemon, web) = start().await;
    elsewhere(&web, "helper", "once").await;
    let question = elsewhere(&web, "helper", "once").await.next();
    read_the_question();
    let (one, two) = tokio::join!(
        press(&web, &question, "helper", "once"),
        press(&web, &question, "helper", "once")
    );
    assert_eq!(daemon.tasks().await.len(), 2);
    let repeated = [&one, &two]
        .iter()
        .filter(|answer| answer.body.contains("data-repeat"))
        .count();
    assert_eq!(repeated, 1, "{} {}", one.body, two.body);
    assert!(one.sent && two.sent);
    assert!(elsewhere(&web, "helper", "once").await.asks());
}

#[tokio::test]
async fn two_tabs_confirming_make_at_most_one_task_each() {
    let (daemon, web) = start().await;
    elsewhere(&web, "helper", "once").await;
    let first = elsewhere(&web, "helper", "once").await.next();
    let second = elsewhere(&web, "helper", "once").await.next();
    read_the_question();
    tokio::join!(
        press(&web, &first, "helper", "once"),
        press(&web, &second, "helper", "once")
    );
    assert_eq!(daemon.tasks().await.len(), 3);
}

#[tokio::test]
async fn two_forms_pressed_together_make_one_task_and_one_question() {
    let (daemon, web) = start().await;
    let (one, two) = tokio::join!(
        elsewhere(&web, "helper", "once"),
        elsewhere(&web, "helper", "once")
    );
    assert!(one.asks() != two.asks());
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn a_confirmation_covers_only_the_text_and_agent_it_was_asked_about() {
    let (daemon, web) = start().await;
    elsewhere(&web, "helper", "one").await;
    elsewhere(&web, "helper", "two").await;
    let question = elsewhere(&web, "helper", "one").await.next();
    read_the_question();
    // Edited to another remembered text: asked about that one instead.
    let other = press(&web, &question, "helper", "two").await;
    assert!(other.asks());
    // And the first question's answer does not carry over.
    assert!(press(&web, &question, "helper", "one").await.asks());
    assert_eq!(daemon.tasks().await.len(), 2);
    // Another agent, or other text, is its own send.
    assert!(elsewhere(&web, "mailbox", "one").await.sent);
    assert!(elsewhere(&web, "helper", "three").await.sent);
    assert_eq!(daemon.tasks().await.len(), 4);
}

#[tokio::test]
async fn nothing_unconfirmed_is_forgotten_to_make_room() {
    let (_home, web, mut asked) = start_unknown().await;
    for n in 0..MAX_UNCONFIRMED {
        elsewhere(&web, "helper", &n.to_string()).await;
    }
    let over = elsewhere(&web, "helper", "one more").await;
    assert!(
        over.body.contains("data-full") && !over.sent,
        "{}",
        over.body
    );
    assert!(elsewhere(&web, "helper", "0").await.asks());
    assert_eq!(count(&mut asked), MAX_UNCONFIRMED);
}

#[test]
fn the_page_script_keeps_nothing_in_browser_storage() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/assets/app.js");
    let script = std::fs::read_to_string(script).unwrap();
    assert!(!script.contains("localStorage") && !script.contains("sessionStorage"));
}

#[tokio::test]
async fn a_double_click_on_the_question_is_asked_again() {
    let (daemon, web) = start().await;
    elsewhere(&web, "helper", "once").await;
    // The second click lands at once on the id that came with the question.
    let still = freeze();
    let question = elsewhere(&web, "helper", "once").await;
    let second = press(&web, &question.next(), "helper", "once").await;
    assert!(second.asks() && !second.sent && second.next() != question.next());
    assert_eq!(daemon.tasks().await.len(), 1);
    drop(still);
    read_the_question();
    assert!(press(&web, &second.next(), "helper", "once").await.sent);
    assert_eq!(daemon.tasks().await.len(), 2);
}

#[tokio::test]
async fn an_edited_press_on_a_form_that_was_sent_leaves_the_first_text_asked_about() {
    let (daemon, web) = start().await;
    let form = issue(&web);
    press(&web, &form, "helper", "once").await;
    let edited = press(&web, &form, "helper", "edited").await;
    assert!(edited.acknowledges().is_none(), "{}", edited.body);
    assert!(elsewhere(&web, "helper", "once").await.asks());
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn other_text_after_an_unanswered_send_is_reported_as_not_sent() {
    let daemon = Daemon::start().await;
    let reply = nunchi_core::ipc::Reply::Task(daemon.ask("helper", "a task to answer with").await);
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("slow.sock");
    let (mut asked, release) = fake_daemon(&socket, Some(serde_json::to_string(&reply).unwrap()));
    let web = Web::start(socket).await;
    web.log_in().await;
    let form = issue(&web);
    let late = outlast(&mut asked, press(&web, &form, "helper", "once")).await;
    assert_eq!(late.status, 504);
    let other = press(&web, &form, "helper", "other").await;
    assert!(other.body.contains("안\u{a0}보냈어"), "{}", other.body);
    assert!(!other.sent && other.next() != form);
    assert_eq!(count(&mut asked), 0, "the other text was handed over");
    release.send(true).unwrap();
}

#[tokio::test]
async fn a_send_that_fails_inside_the_server_is_reported_as_unconfirmed() {
    let (_daemon, web) = start().await;
    web.app.forms.lock().unwrap().panics = true;
    let form = issue(&web);
    let failed = press(&web, &form, "helper", "once").await;
    assert_eq!(failed.status, 200);
    assert!(!failed.sent && failed.acknowledges().is_none());
    assert!(failed.body.contains("확인하지"), "{}", failed.body);
    web.app
        .forms
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .panics = false;
    assert!(press(&web, &failed.next(), "helper", "once").await.asks());
}
