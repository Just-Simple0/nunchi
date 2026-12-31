//! Automatic hand-overs: turned on only after they were confirmed, started only the way the
//! page showed, and stopped from every place that says one is going on.

use std::time::Duration;

use nunchi_core::provider::ProviderEvent;
use nunchi_core::room::{Room, RoomQuery};
use nunchi_core::run::{Relay, RunStop};
use reqwest::{Response, header};

use super::harness::{Daemon, HOSTILE, Web, leap, unanswering};
use super::rooms::{field, post, start};
use crate::Lang;
use crate::send::{issue_switch, lock};

const BOTH: [&str; 2] = ["helper", "mailbox"];
const SETTINGS: &str = "/room/relay?id=trip";

async fn room(daemon: &Daemon) -> Room {
    let query = RoomQuery {
        room_id: Some("trip".into()),
        ..Default::default()
    };
    daemon.client().rooms(query).await.unwrap().rooms.remove(0)
}

fn chosen<'a>(step: &'a str, order: &[&'a str], hand_overs: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![("step", step), ("hand_overs", hand_overs)];
    fields.extend(order.iter().map(|&agent| ("agent", agent)));
    fields
}

/// The page that confirms these settings, asked for as the settings form does.
async fn review(web: &Web, order: &[&str], hand_overs: &str) -> String {
    let review = post(web, SETTINGS, &chosen("review", order, hand_overs)).await;
    assert_eq!(review.status(), 200);
    review.text().await.unwrap()
}

/// Presses the button of that page, with these values.
async fn confirm(web: &Web, page: &str, order: &[&str], hand_overs: &str) -> Response {
    let id = field(page, "form");
    let mut fields = chosen("on", order, hand_overs);
    fields.push(("form", &id));
    post(web, SETTINGS, &fields).await
}

/// Turns the automatic mode on, or changes it, the only way there is.
async fn turn_on(web: &Web, order: &[&str], hand_overs: &str) {
    let page = review(web, order, hand_overs).await;
    let on = confirm(web, &page, order, hand_overs).await;
    assert_eq!(on.status(), 303);
}

async fn automatic(lang: Lang) -> (Daemon, Web) {
    let (daemon, web) = start(lang).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    turn_on(&web, &["mailbox", "helper"], "3").await;
    (daemon, web)
}

/// The fields of the composer on the room's page, with this text.
fn composer(page: &str, prompt: &str) -> Vec<(String, String)> {
    let (_, form) = page.split_once(r#"id="composer""#).unwrap();
    let mut fields = hidden(form);
    fields.push(("prompt".into(), prompt.into()));
    fields
}

pub(super) fn hidden(form: &str) -> Vec<(String, String)> {
    let (form, _) = form.split_once("</form>").unwrap();
    form.split(r#"<input type="hidden" name=""#)
        .skip(1)
        .map(|input| {
            let (name, rest) = input.split_once('"').unwrap();
            let (_, rest) = rest.split_once(r#"value=""#).unwrap();
            (
                name.into(),
                super::pass::decoded(rest.split_once('"').unwrap().0),
            )
        })
        .collect()
}

async fn send(web: &Web, fields: &[(String, String)]) -> String {
    let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (&**n, &**v)).collect();
    let answer = web.post("/send", &fields).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap()
}

#[tokio::test]
async fn only_the_receivers_of_unread_replies_count() {
    for lang in [Lang::Ko, Lang::En] {
        let (daemon, web) = start(lang).await;
        let order = ["helper", HOSTILE];
        daemon.room("trip", "Trip", &order).await;
        for (path, steps, local) in [
            (order, "1", true),
            ([HOSTILE, "helper"], "1", false),
            (order, "2", false),
        ] {
            let page = review(&web, &path, steps).await;
            assert_eq!(
                page.contains(lang.t("컴퓨터 안에서만", "only on this computer")),
                local
            );
            assert_eq!(
                page.contains(lang.t("회사로 보내져", "company behind")),
                !local
            );
        }
    }
}

#[tokio::test]
async fn automatic_mode_is_turned_on_only_from_the_page_that_says_what_can_go_wrong() {
    for lang in [Lang::Ko, Lang::En] {
        let (daemon, web) = start(lang).await;
        daemon.room("trip", "Busan trip", &BOTH).await;
        let edit = web.page("/room/edit?id=trip").await;
        // Nobody is chosen for the user, and three times is only a number.
        assert_eq!(edit.matches(r#"<option value="" selected"#).count(), 2);
        assert_eq!(edit.matches(" selected").count(), 3);
        assert!(!edit.contains(r#"value="on""#));

        let order = ["mailbox", "helper"];
        let review = review(&web, &order, "3").await;
        assert!(review.contains("mailbox → helper → mailbox → helper"));
        for (ko, en) in [
            ("숨은 지시", "hidden instructions"),
            ("회사로 보내져", "the company behind"),
            ("사용 한도", "quotas"),
        ] {
            assert!(review.contains(lang.t(ko, en)), "{en}");
        }
        assert!(
            !room(&daemon).await.relay.automatic,
            "a review changes nothing"
        );

        let on = confirm(&web, &review, &order, "3").await;
        assert_eq!(on.status(), 303);
        let relay = room(&daemon).await.relay;
        assert!(relay.automatic && relay.order == order && relay.hand_overs == 3);
        let off = post(&web, SETTINGS, &[("step", "off")]).await;
        assert_eq!(off.status(), 303);
        let relay = room(&daemon).await.relay;
        assert!(!relay.automatic && relay.order == order);
    }
}

#[tokio::test]
async fn an_order_that_cannot_work_is_refused_and_kept_as_it_was_typed() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    for step in ["review", "on"] {
        for (order, hand_overs) in [
            (&["helper"][..], "3"),
            (&["helper", ""], "3"),
            (&["helper", "helper"], "3"),
            (&["helper", "nobody"], "3"),
            (&["helper", "mailbox"], "0"),
            (&["helper", "mailbox"], "11"),
            (&["helper", "mailbox"], "x"),
        ] {
            let refused = post(&web, SETTINGS, &chosen(step, order, hand_overs)).await;
            assert_eq!(refused.status(), 422, "{step} {order:?} {hand_overs}");
            let body = refused.text().await.unwrap();
            assert!(body.contains("at least two different assistants"));
            assert!(body.contains(r#"<option value="helper" selected"#));
        }
    }
    assert!(room(&daemon).await.relay.order.is_empty());
}

#[tokio::test]
async fn a_send_starts_the_run_it_showed_and_the_next_one_waits_for_its_end() {
    let (mut daemon, web) = automatic(Lang::En).await;
    let page = web.page("/room?id=trip").await;
    let (_, form) = page.split_once(r#"id="composer""#).unwrap();
    assert!(form.contains("mailbox → helper → mailbox → helper"));
    assert!(form.contains("3 times") && !form.contains("checkbox"));
    for path in ["/part/nav?at=chat", "/part/room?id=trip", "/part/rooms"] {
        assert!(web.page(path).await.contains(">Auto"), "{path}");
    }
    assert!(send(&web, &composer(&page, "plan")).await.contains("Sent."));
    let first = daemon.tasks().await.remove(0);
    assert_eq!(first.agent, "mailbox");
    let going = web.page("/part/room?id=trip").await;
    assert!(going.contains("0 of 3 done") && going.contains("run-stop"));

    let again = web.page("/room?id=trip").await;
    let refused = send(&web, &composer(&again, "another")).await;
    assert!(refused.contains("Not sent.") && refused.contains("/room/stop?id=trip"));
    assert_eq!(daemon.tasks().await.len(), 1);

    let client = daemon.client();
    daemon.record(&first.id, ProviderEvent::Reply("answer".into()));
    // The reply was written beside the daemon, which looks when it records something itself.
    client.ask("mailbox", "elsewhere").await.unwrap();
    let second = daemon.sent.recv().await.unwrap();
    let going = web.page("/part/room?id=trip").await;
    assert!(going.contains("1 of 3 done") && going.contains("Passed on automatically → helper"));
    let source = format!(r#"/task?id={}">From mailbox"#, first.id);
    assert!(going.contains(&source), "{going}");
    let detail = web.page(&format!("/part/task?id={second}")).await;
    assert!(detail.contains("(passed on automatically)"));

    let stop = web.page("/room/stop?id=trip").await;
    let run = field(&stop, "run");
    let stopped = post(&web, "/room/stop?id=trip", &[("run", &run)]).await;
    assert_eq!(stopped.status(), 303);
    assert_eq!(
        room(&daemon).await.run.unwrap().stop,
        Some(RunStop::Pressed)
    );
    let after = web.page("/part/room?id=trip").await;
    assert!(after.contains("You stopped it.") && after.contains("keeps running"));
    assert!(!after.contains("run-stop"));
    let next = web.page("/room?id=trip").await;
    assert!(
        send(&web, &composer(&next, "another"))
            .await
            .contains("Sent.")
    );
}

#[tokio::test]
async fn a_page_that_shows_another_order_or_number_starts_nothing() {
    let (daemon, web) = automatic(Lang::En).await;
    for (order, hand_overs) in [(["helper", "mailbox"], "3"), (["mailbox", "helper"], "4")] {
        let page = web.page("/room?id=trip").await;
        turn_on(&web, &order, hand_overs).await;
        let refused = send(&web, &composer(&page, "plan")).await;
        assert!(refused.contains("Refresh and check"), "{refused}");
    }
    let page = web.page("/room?id=trip").await;
    post(&web, SETTINGS, &[("step", "off")]).await;
    let refused = send(&web, &composer(&page, "plan")).await;
    assert!(refused.contains("Refresh and check"), "{refused}");
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn the_mode_and_a_stop_need_the_session_the_origin_and_the_token() {
    let (daemon, web) = automatic(Lang::En).await;
    let page = web.page("/room?id=trip").await;
    send(&web, &composer(&page, "plan")).await;
    let run = room(&daemon).await.run.unwrap().id;
    let csrf = web.app.secrets.csrf.clone();
    let wrong = "0".repeat(64);
    for (path, own) in [
        (SETTINGS, ("step", "off")),
        ("/room/stop?id=trip", ("run", run.as_str())),
    ] {
        let fields = |csrf| [("csrf", csrf), own];
        let url = format!("{}{}{path}", web.url, web.app.secrets.base);
        let bare = || web.http.post(&url).form(&fields(&csrf));
        for (request, status) in [
            (bare().header(header::ORIGIN, &web.url), 401),
            (bare().header(header::COOKIE, web.cookie()), 403),
            (web.post(path, &fields(&wrong)), 403),
            (
                web.post(path, &fields(&csrf))
                    .header("sec-fetch-site", "cross-site"),
                403,
            ),
            (
                web.post(path, &fields(&csrf))
                    .header(header::HOST, "evil.example"),
                421,
            ),
            (web.post(path, &[("run", &*"a".repeat(70_000))]), 413),
        ] {
            assert_eq!(request.send().await.unwrap().status(), status, "{path}");
        }
    }
    let kept = room(&daemon).await;
    assert!(kept.relay.automatic && kept.run.unwrap().stop.is_none());
}

/// The same post with this field changed, or without it.
fn with(fields: &[(String, String)], name: &str, value: Option<&str>) -> Vec<(String, String)> {
    let kept = |(field, old): &(String, String)| match value {
        Some(value) if field == name => Some((field.clone(), value.to_owned())),
        None if field == name => None,
        _ => Some((field.clone(), old.clone())),
    };
    fields.iter().filter_map(kept).collect()
}

#[tokio::test]
async fn the_form_of_an_automatic_room_sends_only_what_its_page_showed() {
    let (daemon, web) = automatic(Lang::En).await;
    let shown = composer(&web.page("/room?id=trip").await, "plan");
    // The room now does what the changed posts below say, so only the form's id tells.
    turn_on(&web, &["helper", "mailbox"], "10").await;
    let mut turned = with(&with(&shown, "agent", Some("helper")), "path", None);
    turned.extend(["helper", "mailbox"].map(|agent| ("path".into(), agent.into())));
    let composers = lock(&web.app).issue().unwrap();
    for changed in [
        with(&turned, "hand_overs", Some("10")),
        with(&shown, "hand_overs", Some("10")),
        with(&shown, "hand_overs", None),
        with(&shown, "agent", Some("helper")),
        with(&shown, "path", Some("mailbox")),
        with(&shown, "path", None),
        with(&shown, "room", None),
        with(&shown, "form", Some(&composers)),
    ] {
        let answer = send(&web, &changed).await;
        assert!(answer.contains("out of date"), "{changed:?} {answer}");
        // Nor does it get an id to try the same with.
        let offers = answer.contains(r#"name="form""#);
        let run = changed.iter().any(|(name, _)| name == "path");
        assert_eq!(offers, !run, "{answer}");
    }
    assert!(daemon.tasks().await.is_empty());
    assert_eq!(room(&daemon).await.run, None);

    // None of that used the form up, and it starts what it showed once the room does that.
    turn_on(&web, &["mailbox", "helper"], "3").await;
    assert!(send(&web, &shown).await.contains("Sent."));
    let run = room(&daemon).await.run.unwrap();
    assert_eq!((run.task.agent.as_str(), run.hand_overs), ("mailbox", 3));
}

#[tokio::test]
async fn the_next_id_and_a_confirmation_are_bound_to_the_same_order() {
    let (daemon, web) = automatic(Lang::En).await;
    let mut fields = composer(&web.page("/room?id=trip").await, "plan");
    for question in [false, true] {
        let answer = send(&web, &fields).await;
        assert_eq!(answer.contains("data-question"), question, "{answer}");
        fields = with(&fields, "form", Some(&field(&answer, "form")));
        if question {
            assert_eq!(hidden(&answer), fields);
        }
        let other = send(&web, &with(&fields, "hand_overs", Some("4"))).await;
        assert!(other.contains("out of date"), "{other}");
        let run = room(&daemon).await.run.unwrap();
        daemon.client().stop_run(&run.id).await.unwrap();
    }
    assert_eq!(daemon.tasks().await.len(), 1);
    leap(Duration::from_secs(1));
    assert!(send(&web, &fields).await.contains("Sent."));
    let run = room(&daemon).await.run.unwrap();
    assert_eq!((run.stop, daemon.tasks().await.len()), (None, 2));
}

#[tokio::test]
async fn boxes_opened_before_the_room_became_automatic_send_only_to_the_ticked_ones() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    let mut boxes = composer(&web.page("/room?id=trip").await, "plan");
    turn_on(&web, &["mailbox", "helper"], "3").await;
    assert!(send(&web, &boxes).await.contains("Choose at least one"));
    boxes.push(("agent".into(), "helper".into()));
    // An order added to that form is not one its page showed.
    let mut forged = boxes.clone();
    forged.extend(["helper", "mailbox"].map(|agent| ("path".into(), agent.into())));
    forged.push(("hand_overs".into(), "3".into()));
    assert!(send(&web, &forged).await.contains("out of date"));
    assert!(daemon.tasks().await.is_empty());

    let sent = send(&web, &boxes).await;
    assert!(sent.contains("Sent."), "{sent}");
    let task = daemon.tasks().await.remove(0);
    daemon.record(&task.id, ProviderEvent::Reply("answer".into()));
    daemon.client().ask("mailbox", "elsewhere").await.unwrap();
    assert_eq!(
        (task.agent.as_str(), room(&daemon).await.run),
        ("helper", None)
    );
    assert_eq!(daemon.tasks().await.len(), 2);

    // While a run goes on the same kind of form sends nothing and says why.
    let page = web.page("/room?id=trip").await;
    assert!(send(&web, &composer(&page, "go")).await.contains("Sent."));
    let next = with(&boxes, "form", Some(&field(&sent, "form")));
    let refused = send(&web, &with(&next, "prompt", Some("more"))).await;
    assert!(refused.contains("Not sent.") && refused.contains("/room/stop?id=trip"));
    assert_eq!(daemon.tasks().await.len(), 3);
}

#[tokio::test]
async fn a_daemon_that_does_not_know_automatic_rooms_has_to_be_restarted() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("old.sock");
    let _asked = unanswering(&socket, |line| {
        Some(if line.contains(r#""op":"change_room""#) {
            "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"malformed request: unknown field `automatic`, expected one of `room_id`\"}}\n"
        } else {
            "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"other\"}}\n"
        })
    });
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let relay = Relay {
        automatic: true,
        order: BOTH.map(str::to_owned).to_vec(),
        hand_overs: 3,
    };
    let id = issue_switch(&web.app, "trip", &relay).unwrap();
    let mut fields = chosen("on", &BOTH, "3");
    fields.push(("form", &id));
    let refused = post(&web, SETTINGS, &fields).await;
    assert_eq!(refused.status(), 422);
    let refused = refused.text().await.unwrap();
    assert!(refused.contains("Not saved.") && refused.contains("daemon is too old"));
}

#[tokio::test]
async fn a_refused_switch_back_shows_the_stored_order() {
    let (daemon, web) = automatic(Lang::En).await;
    turn_on(&web, &["mailbox", "helper"], "5").await;
    let query = RoomQuery {
        room_id: Some("trip".into()),
        ..Default::default()
    };
    let page = daemon.client().rooms(query).await.unwrap();
    let page = serde_json::to_string(&page).unwrap();
    let stored = format!("{{\"v\":3,\"body\":{{\"type\":\"rooms\",\"data\":{page}}}}}\n");
    let stored: &str = stored.leak();
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("full.sock");
    // Reads the room as it is and changes nothing.
    let _asked = unanswering(&socket, move |line| {
        Some(if line.contains(r#""op":"rooms""#) {
            stored
        } else {
            "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"disk full\"}}\n"
        })
    });
    let web = Web::with_language(socket.clone(), Some(Lang::En), None).await;
    web.log_in().await;
    let refused = post(&web, SETTINGS, &[("step", "off")]).await;
    assert_eq!(refused.status(), 422);
    let refused = refused.text().await.unwrap();
    assert!(refused.contains("Not saved."), "{refused}");
    for chosen in ["mailbox", "helper", "5"] {
        let option = format!(r#"<option value="{chosen}" selected"#);
        assert!(refused.contains(&option), "{chosen}: {refused}");
    }
    for lang in [Lang::Ko, Lang::En] {
        let web = Web::with_language(socket.clone(), Some(lang), None).await;
        web.log_in().await;
        assert!(
            review(&web, &BOTH, "1")
                .await
                .contains(lang.t("회사로 보내져", "company behind"))
        );
    }
}

#[tokio::test]
async fn only_what_a_confirmation_page_showed_is_turned_on() {
    let (daemon, web) = start(Lang::En).await;
    for id in ["trip", "work"] {
        daemon.room(id, id, &BOTH).await;
    }
    let order = ["mailbox", "helper"];
    let page = review(&web, &order, "3").await;
    let id = field(&page, "form");
    let composers = lock(&web.app).issue().unwrap();
    for (path, id, order, hand_overs) in [
        (SETTINGS, "", order, "3"),
        (SETTINGS, &*"0".repeat(64), order, "3"),
        (SETTINGS, &composers, order, "3"),
        (SETTINGS, &id, ["helper", "mailbox"], "3"),
        (SETTINGS, &id, order, "4"),
        ("/room/relay?id=work", &id, order, "3"),
    ] {
        let mut fields = chosen("on", &order, hand_overs);
        fields.push(("form", id));
        let refused = post(&web, path, &fields).await;
        assert_eq!(refused.status(), 422, "{path} {order:?} {hand_overs}");
        let refused = refused.text().await.unwrap();
        assert!(refused.contains("Nothing was changed."), "{refused}");
        assert!(refused.contains("hidden instructions"), "the whole page");
        assert!(refused.contains(&format!("{} → {}", order[0], order[1])));
        assert_eq!(room(&daemon).await.relay, Relay::default());
    }
    // None of that used the id up, and the page shown instead confirms what it shows.
    assert_eq!(confirm(&web, &page, &order, "3").await.status(), 303);
    let direct = post(&web, SETTINGS, &chosen("on", &["helper", "mailbox"], "8")).await;
    let shown = direct.text().await.unwrap();
    assert_eq!(room(&daemon).await.relay.hand_overs, 3);
    let turned = confirm(&web, &shown, &["helper", "mailbox"], "8").await;
    assert_eq!(turned.status(), 303);
    let relay = room(&daemon).await.relay;
    assert_eq!((relay.order[0].as_str(), relay.hand_overs), ("helper", 8));
}

#[tokio::test]
async fn a_confirmation_works_once_and_a_double_press_is_harmless() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    let order = ["mailbox", "helper"];
    let page = review(&web, &order, "3").await;
    let (one, two) = tokio::join!(
        confirm(&web, &page, &order, "3"),
        confirm(&web, &page, &order, "3")
    );
    assert_eq!((one.status().as_u16(), two.status().as_u16()), (303, 303));
    // Nor does one that comes late end what has begun since.
    let composed = composer(&web.page("/room?id=trip").await, "plan");
    assert!(send(&web, &composed).await.contains("Sent."));
    assert_eq!(confirm(&web, &page, &order, "3").await.status(), 303);
    assert_eq!(room(&daemon).await.run.unwrap().stop, None);

    // Switching back takes one press and no id. The old one does not undo it.
    let off = post(&web, SETTINGS, &[("step", "off")]).await;
    assert_eq!(off.status(), 303);
    let late = confirm(&web, &page, &order, "3").await;
    assert_eq!(late.status(), 422);
    assert!(late.text().await.unwrap().contains("Nothing was changed."));
    assert!(!room(&daemon).await.relay.automatic);
}

#[tokio::test]
async fn a_confirmation_of_an_assistant_that_left_meanwhile_is_refused_by_the_daemon() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    let page = review(&web, &BOTH, "3").await;
    let fields = [("name", "Busan trip"), ("agent", "helper")];
    post(&web, "/room/edit?id=trip", &fields).await;
    let refused = confirm(&web, &page, &BOTH, "3").await;
    assert_eq!(refused.status(), 422);
    let refused = refused.text().await.unwrap();
    assert!(refused.contains("at least two different assistants"));
    assert!(!room(&daemon).await.relay.automatic);
}

#[tokio::test]
async fn the_edit_page_says_what_ends_a_run_and_the_same_assistants_do_not() {
    let (daemon, web) = automatic(Lang::En).await;
    let warning = "Adding or removing an assistant of this room";
    let edit = "/room/edit?id=trip";
    assert!(!web.page(edit).await.contains(warning));
    let composed = composer(&web.page("/room?id=trip").await, "plan");
    assert!(send(&web, &composed).await.contains("Sent."));
    assert!(web.page(edit).await.contains(warning));
    let mut fields = vec![
        ("name", "Jeju trip"),
        ("agent", BOTH[0]),
        ("agent", BOTH[1]),
    ];
    assert_eq!(post(&web, edit, &fields).await.status(), 303);
    let renamed = room(&daemon).await;
    assert_eq!(
        (&*renamed.name, renamed.run.unwrap().stop),
        ("Jeju trip", None)
    );
    fields.push(("agent", HOSTILE));
    assert_eq!(post(&web, edit, &fields).await.status(), 303);
    let changed = room(&daemon).await;
    assert_eq!(changed.run.unwrap().stop, Some(RunStop::Changed));
    assert!(changed.relay.automatic, "the order still holds");
}

#[tokio::test]
async fn a_stop_with_the_id_of_another_run_changes_nothing_and_says_so() {
    let (daemon, web) = automatic(Lang::En).await;
    daemon.room("work", "Work", &BOTH).await;
    let work = "/room/relay?id=work";
    let page = post(&web, work, &chosen("review", &BOTH, "3")).await;
    let id = field(&page.text().await.unwrap(), "form");
    let mut on = chosen("on", &BOTH, "3");
    on.push(("form", &id));
    assert_eq!(post(&web, work, &on).await.status(), 303);
    let begin = async |room: &str, text: &str| {
        let page = web.page(&format!("/room?id={room}")).await;
        assert!(send(&web, &composer(&page, text)).await.contains("Sent."));
        field(&web.page(&format!("/room/stop?id={room}")).await, "run")
    };
    let stop = async |run: &str| {
        let answer = post(&web, "/room/stop?id=trip", &[("run", run)]).await;
        (answer.status().as_u16(), answer.text().await.unwrap())
    };
    let stop_of = async |id: &str| {
        let query = RoomQuery {
            room_id: Some(id.into()),
            ..Default::default()
        };
        let mut page = daemon.client().rooms(query).await.unwrap();
        page.rooms.remove(0).run.unwrap().stop
    };
    let runs = async || (stop_of("trip").await, stop_of("work").await);
    let first = begin("trip", "one").await;
    let other = begin("work", "two").await;
    for wrong in [&*other, "nothing"] {
        let (status, said) = stop(wrong).await;
        assert_eq!((status, runs().await), (422, (None, None)), "{wrong}");
        assert!(said.contains("Nothing was stopped."), "{said}");
        // The right button is on that page.
        assert_eq!(field(&said, "run"), first);
    }
    let pressed = Some(RunStop::Pressed);
    assert_eq!(
        post(&web, "/room/stop?id=trip", &[("run", &first)])
            .await
            .status(),
        303
    );
    let (status, said) = stop(&first).await;
    assert_eq!((status, runs().await), (422, (pressed, None)));
    assert!(said.contains("already ended or stopped") && said.contains("You stopped it."));
    // The next one is not stopped with the button of the one before.
    begin("trip", "three").await;
    let (status, said) = stop(&first).await;
    assert_eq!((status, runs().await), (422, (None, None)));
    assert!(said.contains("Nothing was stopped."), "{said}");
}

#[tokio::test]
async fn the_whole_order_is_shown_where_one_request_takes_another_way() {
    for lang in [Lang::Ko, Lang::En] {
        let (daemon, web) = start(lang).await;
        daemon
            .room("trip", "Busan trip", &[BOTH[0], BOTH[1], HOSTILE])
            .await;
        let hostile = maud::html! { (HOSTILE) }.into_string();
        let three = format!("helper → mailbox → {hostile}");
        for (order, hand_overs, whole, path) in [
            (
                &[BOTH[0], BOTH[1], HOSTILE][..],
                "1",
                Some(&*three),
                "helper → mailbox",
            ),
            (
                &BOTH,
                "3",
                Some("helper → mailbox"),
                "helper → mailbox → helper → mailbox",
            ),
            (&BOTH, "1", None, "helper → mailbox"),
        ] {
            let page = review(&web, order, hand_overs).await;
            assert_eq!(confirm(&web, &page, order, hand_overs).await.status(), 303);
            let room = web.page("/room?id=trip").await;
            let shown = |id: &str, page: &str| {
                let (_, rest) = page.split_once(&format!(r#"id="{id}""#))?;
                let (_, rest) = rest.split_once('>')?;
                Some(rest.split_once('<').unwrap().0.to_owned())
            };
            assert_eq!(shown("review-path", &page).as_deref(), Some(path));
            assert_eq!(shown("review-order", &page).as_deref(), whole);
            let (this, all) = match lang {
                Lang::Ko => ("이번 요청: ", "전체 순서: "),
                Lang::En => ("This request: ", "Whole order: "),
            };
            let this = whole.map_or(path.to_owned(), |_| format!("{this}{path}"));
            assert_eq!(shown("path", &room), Some(this));
            assert_eq!(
                shown("whole-order", &room),
                whole.map(|whole| format!("{all}{whole}"))
            );
        }
    }
}
