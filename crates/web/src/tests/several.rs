//! One press in a room for several assistants: one task each, and an answer for each.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use nunchi_core::ipc::Reply;

use super::harness::{Daemon, Web, leap, unanswering};
use super::rooms::{field, post, start};
use crate::Lang;
use crate::send::{EACH_WITHIN, lock};

const BOTH: [&str; 2] = ["helper", "mailbox"];

fn recipients(form: &str) -> Vec<String> {
    super::relay::hidden(form)
        .into_iter()
        .filter(|(name, _)| name == "agent")
        .map(|(_, id)| id)
        .collect()
}

fn issue(web: &Web) -> String {
    lock(&web.app).issue().unwrap()
}

/// The answer to a press, and whether the box is cleared.
async fn press(web: &Web, form: &str, agents: &[&str], prompt: &str) -> (String, bool) {
    let mut fields = vec![("form", form), ("room", "trip"), ("prompt", prompt)];
    fields.extend(agents.iter().map(|&agent| ("agent", agent)));
    let answer = post(web, "/send", &fields).await;
    assert_eq!(answer.status(), 200);
    let sent = answer.headers().contains_key("hx-trigger");
    (answer.text().await.unwrap(), sent)
}

async fn trip(lang: Lang) -> (Daemon, Web) {
    let (daemon, web) = start(lang).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    (daemon, web)
}

/// No event htmx or an older script fires: those leave the text and the choice in place.
pub fn only_the_script_says_it_was_seen(body: &str) {
    let ack = body.split_once("data-ack").unwrap().1;
    let ack = ack.split_once('>').unwrap().0;
    assert!(ack.contains(r#"hx-trigger="nunchi-seen""#), "{ack}");
}

/// Whom the page script takes off the next press.
fn done(body: &str) -> Vec<&str> {
    body.split(r#"data-done=""#)
        .skip(1)
        .map(|rest| rest.split_once('"').unwrap().0)
        .collect()
}

#[tokio::test]
async fn a_room_offers_boxes_that_neither_refresh_nor_tick_themselves() {
    let (daemon, web) = trip(Lang::En).await;
    daemon.room("solo", "Solo", &["helper"]).await;
    for (room, count) in [("trip", 2), ("solo", 1)] {
        let page = web.page(&format!("/room?id={room}")).await;
        let (_, composer) = page.split_once(r#"id="composer""#).unwrap();
        assert!(!composer.contains("<select"));
        // No event htmx or an older script fires, and no timer of its own.
        let own = r#"hx-trigger="nunchi-agents""#;
        assert_eq!(composer.matches(own).count(), 1);
        assert_eq!(composer.matches("hx-trigger").count(), 1);
        let part = web.page(&format!("/part/agents?room={room}")).await;
        for boxes in [composer, &part] {
            assert_eq!(boxes.matches(r#"type="checkbox""#).count(), count);
            assert_eq!(boxes.matches(r#"autocomplete="off""#).count(), count);
            assert!(!boxes.contains(" checked"), "{room} {boxes}");
        }
    }
    let all = web.page("/chat").await;
    assert!(all.contains(r#"<select id="agent""#) && !all.contains("checkbox"));
}

#[tokio::test]
async fn one_press_makes_one_task_for_each_and_the_same_form_makes_no_more() {
    let (daemon, web) = trip(Lang::En).await;
    let form = issue(&web);
    let (one, two) = tokio::join!(
        press(&web, &form, &BOTH, "find a hotel"),
        press(&web, &form, &BOTH, "find a hotel")
    );
    let three = press(&web, &form, &BOTH, "find a hotel").await;
    for (body, sent) in [&one, &two, &three] {
        assert!(sent, "{body}");
        assert_eq!(body.matches("Sent. ").count(), 2, "{body}");
        assert!(done(body).is_empty());
        only_the_script_says_it_was_seen(body);
    }
    let repeated = |(body, _): &&(String, bool)| body.contains("data-repeat");
    assert_eq!([&one, &two, &three].into_iter().filter(repeated).count(), 2);
    let tasks = daemon.tasks().await;
    let mut agents: Vec<&str> = tasks.iter().map(|task| &*task.agent).collect();
    agents.sort_unstable();
    assert_eq!(agents, BOTH);
    for task in &tasks {
        let task = daemon.client().status(&task.id).await.unwrap();
        assert_eq!(task.prompt, "find a hotel");
        assert_eq!(task.room.unwrap().id, "trip");
        assert!(three.0.contains(&format!("/task?id={}", task.id)));
    }
}

#[tokio::test]
async fn each_assistant_gets_its_own_key_from_the_form() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("d.sock");
    let asks = Arc::new(Mutex::new(Vec::new()));
    let seen = asks.clone();
    let _asked = unanswering(&socket, move |line| {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        let body = &request["body"];
        if body["op"] == "ask" {
            let text = |name: &str| body[name].as_str().unwrap().to_owned();
            let asked = (text("agent"), text("idempotency_key"));
            seen.lock().unwrap().push(asked);
        }
        // Refused, so the same form may be used again.
        Some("{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"no\"}}\n")
    });
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let form = issue(&web);
    for _ in 0..2 {
        press(&web, &form, &BOTH, "x").await;
    }
    press(&web, &issue(&web), &BOTH, "x").await;
    let asks = asks.lock().unwrap();
    let keys = |agent: &str| -> Vec<String> {
        let own = asks.iter().filter(|(to, _)| to == agent);
        own.map(|(_, key)| key.clone()).collect()
    };
    let (helper, mailbox) = (keys("helper"), keys("mailbox"));
    for keys in [&helper, &mailbox] {
        assert!(keys[0] == keys[1] && keys[1] != keys[2], "{keys:?}");
    }
    assert!(helper[0] != mailbox[0] && helper[0].starts_with(&form));
}

#[tokio::test]
async fn if_one_may_have_the_text_nothing_goes_and_the_question_covers_that_set_only() {
    let (daemon, web) = trip(Lang::En).await;
    press(&web, &issue(&web), &["mailbox"], "once").await;
    let (question, sent) = press(&web, &issue(&web), &BOTH, "once").await;
    assert!(question.contains("data-question") && !sent);
    assert!(question.contains("<strong>mailbox</strong>"), "{question}");
    assert_eq!(recipients(&question), BOTH);
    assert_eq!(field(&question, "room"), "trip");
    assert_eq!(daemon.tasks().await.len(), 1);
    leap(Duration::from_secs(1));

    // Fewer assistants, or other text, is not what was asked about.
    let id = field(&question, "form");
    let (other, _) = press(&web, &id, &["mailbox"], "once").await;
    assert!(other.contains("data-question"), "{other}");
    let (spent, _) = press(&web, &id, &BOTH, "once").await;
    assert!(spent.contains("data-question"), "{spent}");
    // Pressed at once, it is only the rest of a double click.
    let (hasty, _) = press(&web, &field(&spent, "form"), &BOTH, "once").await;
    assert!(hasty.contains("<strong>mailbox</strong>"), "{hasty}");
    assert_eq!(daemon.tasks().await.len(), 1);

    leap(Duration::from_secs(1));
    let (body, sent) = press(&web, &field(&hasty, "form"), &BOTH, "once").await;
    assert!(sent, "{body}");
    assert_eq!(daemon.tasks().await.len(), 3);
}

#[tokio::test]
async fn a_confirmation_asks_again_when_another_of_them_got_the_text_meanwhile() {
    let (daemon, web) = trip(Lang::En).await;
    press(&web, &issue(&web), &["mailbox"], "once").await;
    let (question, _) = press(&web, &issue(&web), &BOTH, "once").await;
    assert!(!question.contains("<strong>helper</strong>"), "{question}");
    let (_, sent) = press(&web, &issue(&web), &["helper"], "once").await;
    assert!(sent, "from another tab");
    leap(Duration::from_secs(1));

    let (again, sent) = press(&web, &field(&question, "form"), &BOTH, "once").await;
    assert!(again.contains("data-question") && !sent, "{again}");
    assert!(again.contains("<strong>helper, mailbox</strong>"));
    assert_eq!(daemon.tasks().await.len(), 2, "nobody got it again");
    leap(Duration::from_secs(1));
    let (_, sent) = press(&web, &field(&again, "form"), &BOTH, "once").await;
    assert!(sent);
    assert_eq!(daemon.tasks().await.len(), 4);
}

#[tokio::test]
async fn one_that_cannot_be_sent_to_does_not_hold_back_the_other() {
    for (lang, off, sent) in [
        (Lang::Ko, "못\u{a0}보냈어", "맡겼어."),
        (Lang::En, "Not sent.", "Sent."),
    ] {
        let (daemon, web) = trip(lang).await;
        daemon
            .client()
            .disable_route("mailbox", "suspended")
            .await
            .unwrap();
        let (body, cleared) = press(&web, &issue(&web), &BOTH, "find").await;
        assert!(!cleared, "the text stays for the other");
        assert!(body.contains(off) && body.contains(sent), "{body}");
        assert!(body.contains("suspended"), "why it was refused");
        assert_eq!(done(&body), ["helper"], "only the other stays ticked");
        only_the_script_says_it_was_seen(&body);
        let tasks = daemon.tasks().await;
        assert_eq!((tasks.len(), &*tasks[0].agent), (1, "helper"));
        // It was certainly not sent, so it is not asked about; the other one is.
        let next = field(&body, "form");
        let (again, _) = press(&web, &next, &["mailbox"], "find").await;
        assert!(!again.contains("data-question"), "{again}");
        let (both, _) = press(&web, &issue(&web), &BOTH, "find").await;
        assert!(both.contains("<strong>helper</strong>"), "{both}");
        assert_eq!(daemon.tasks().await.len(), 1);
    }
}

#[tokio::test]
async fn one_that_never_answers_is_unconfirmed_and_the_other_is_still_reported() {
    let daemon = Daemon::start().await;
    let task = daemon.ask("helper", "a task to answer with").await;
    let reply = serde_json::to_string(&Reply::Task(task)).unwrap();
    let reply: &'static str = format!("{{\"v\":3,\"body\":{reply}}}\n").leak();
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("slow.sock");
    let mut asked = unanswering(&socket, move |line| {
        (!line.contains(r#""agent":"mailbox""#)).then_some(reply)
    });
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let form = issue(&web);
    let ((body, cleared), ()) = tokio::join!(press(&web, &form, &BOTH, "find"), async {
        asked.recv().await.unwrap();
        while lock(&web.app).unseen().0 == 0 {
            tokio::task::yield_now().await;
        }
        leap(EACH_WITHIN);
    });
    assert!(body.contains("Sent.") && body.contains("Could not confirm"));
    assert!(!cleared);
    assert_eq!(done(&body), BOTH);
    // Showing this answer settles what went, not what nobody knows.
    assert_eq!(post(&web, "/ack", &[("form", &form)]).await.status(), 204);
    let (question, _) = press(&web, &issue(&web), &BOTH, "find").await;
    let (question, form) = question.split_once("<form ").unwrap();
    assert!(question.contains("data-question"), "{question}");
    assert!(question.contains("<strong>mailbox</strong>") && !question.contains("helper"));
    assert_eq!(recipients(form), BOTH);
}

#[tokio::test]
async fn an_edited_press_says_what_became_of_the_earlier_one() {
    let (daemon, web) = trip(Lang::En).await;
    daemon
        .client()
        .disable_route("mailbox", "suspended")
        .await
        .unwrap();
    let form = issue(&web);
    press(&web, &form, &BOTH, "first").await;
    let (edited, sent) = press(&web, &form, &BOTH, "second").await;
    assert!(!sent && edited.contains("current task was not sent"));
    assert!(edited.contains("suspended") && done(&edited).is_empty());
    assert!(!edited.contains("data-ack"), "{edited}");
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn the_same_text_for_fewer_on_a_used_form_is_still_asked_about() {
    let (daemon, web) = trip(Lang::En).await;
    let form = issue(&web);
    press(&web, &form, &BOTH, "find").await;
    // The answer got lost, and one of them was unticked before pressing again.
    let (used, sent) = press(&web, &form, &["helper"], "find").await;
    assert!(!sent && used.contains("current task was not sent"));
    assert!(!used.contains("data-ack"), "{used}");
    let (again, _) = press(&web, &field(&used, "form"), &["helper"], "find").await;
    assert!(again.contains("data-question"), "{again}");
    assert_eq!(daemon.tasks().await.len(), 2);
}

#[tokio::test]
async fn nothing_goes_with_nobody_chosen() {
    let (daemon, web) = trip(Lang::En).await;
    let (body, sent) = press(&web, &issue(&web), &[], "find").await;
    assert!(!sent && body.contains("Choose at least one assistant"));
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn one_press_takes_ten_in_a_room_and_one_outside_before_anything_is_asked() {
    let daemon = Daemon::start().await;
    let task = daemon.ask("helper", "a task to answer with").await;
    let reply = serde_json::to_string(&Reply::Task(task)).unwrap();
    let reply: &'static str = format!("{{\"v\":3,\"body\":{reply}}}\n").leak();
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("d.sock");
    let requests = Arc::new(Mutex::new(0));
    let seen = requests.clone();
    let _asked = unanswering(&socket, move |_| {
        *seen.lock().unwrap() += 1;
        Some(reply)
    });
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let ids: Vec<String> = (0..11).map(|n| format!("a{n}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let longest = "가".repeat(crate::send::MAX_PROMPT_CHARS);
    for (room, agents, said, sent) in [
        (Some("trip"), &ids[..], "at most 10 assistants", 0),
        (None, &ids[..2], "to one assistant", 0),
        (Some("trip"), &["a0", ""], "Choose at least one", 0),
        (Some("trip"), &ids[..10], "Sent.", 10),
        (None, &["a0", "a0"], "Sent.", 1),
    ] {
        *requests.lock().unwrap() = 0;
        let id = issue(&web);
        let mut fields = vec![("form", &*id), ("prompt", &*longest)];
        fields.extend(room.map(|room| ("room", room)));
        fields.extend(agents.iter().map(|&agent| ("agent", agent)));
        let body = post(&web, "/send", &fields).await.text().await.unwrap();
        assert!(body.contains(said), "{agents:?} {body}");
        assert_eq!(*requests.lock().unwrap(), sent, "{agents:?}");
        assert_eq!(lock(&web.app).unseen().0, sent, "{agents:?}");
        lock(&web.app).acknowledge(&id);
    }
}

#[tokio::test]
async fn an_empty_assistant_stores_nothing_from_all_chats_or_a_room() {
    let (daemon, web) = trip(Lang::En).await;
    for room in [None, Some("trip")] {
        for agent in [None, Some("")] {
            let id = issue(&web);
            let mut fields = vec![("form", &*id), ("prompt", "find")];
            fields.extend(room.map(|room| ("room", room)));
            fields.extend(agent.map(|agent| ("agent", agent)));
            let answer = post(&web, "/send", &fields).await;
            assert!(!answer.headers().contains_key("hx-trigger"));
            let body = answer.text().await.unwrap();
            assert!(body.contains("Not sent."), "{room:?} {agent:?} {body}");
        }
    }
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn an_answer_that_is_a_page_of_its_own_leads_back() {
    let (_daemon, web) = trip(Lang::En).await;
    let base = web.app.secrets.base.clone();
    for (room, back) in [
        (
            Some("trip"),
            format!("{base}/room?id=trip\">Back to the room"),
        ),
        (None, format!("{base}/chat\">Back to chat")),
    ] {
        for (prompt, scripted) in [("one", false), ("two", true), ("", false)] {
            let (id, csrf) = (issue(&web), web.app.secrets.csrf.clone());
            let mut fields = vec![("csrf", &*csrf), ("form", &*id), ("prompt", prompt)];
            fields.extend(room.map(|room| ("room", room)));
            fields.push(("agent", "helper"));
            let mut request = web.post("/send", &fields);
            if scripted {
                request = request.header("hx-request", "true");
            }
            let answer = request.send().await.unwrap().text().await.unwrap();
            assert_eq!(answer.contains(&back), !scripted, "{answer}");
        }
    }
}
