//! Automatic hand-overs: turned on only after they were confirmed, started only the way the
//! page showed, and stopped from every place that says one is going on.

use nunchi_core::provider::ProviderEvent;
use nunchi_core::room::{Room, RoomQuery};
use nunchi_core::run::RunStop;
use reqwest::header;

use super::harness::{Daemon, Web};
use super::rooms::{field, post, start};
use crate::Lang;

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

async fn automatic(lang: Lang) -> (Daemon, Web) {
    let (daemon, web) = start(lang).await;
    daemon.room("trip", "Busan trip", &BOTH).await;
    let on = post(&web, SETTINGS, &chosen("on", &["mailbox", "helper"], "3")).await;
    assert_eq!(on.status(), 303);
    (daemon, web)
}

/// The fields of the composer on the room's page, with this text.
fn composer(page: &str, prompt: &str) -> Vec<(String, String)> {
    let (_, form) = page.split_once(r#"id="composer""#).unwrap();
    let (form, _) = form.split_once("</form>").unwrap();
    let mut fields: Vec<(String, String)> = form
        .split(r#"<input type="hidden" name=""#)
        .skip(1)
        .map(|input| {
            let (name, rest) = input.split_once('"').unwrap();
            let (_, rest) = rest.split_once(r#"value=""#).unwrap();
            (name.into(), rest.split_once('"').unwrap().0.into())
        })
        .collect();
    fields.push(("prompt".into(), prompt.into()));
    fields
}

async fn send(web: &Web, fields: &[(String, String)]) -> String {
    let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (&**n, &**v)).collect();
    let answer = web.post("/send", &fields).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap()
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
        let review = post(&web, SETTINGS, &chosen("review", &order, "3")).await;
        assert_eq!(review.status(), 200);
        let review = review.text().await.unwrap();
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

        let on = post(&web, SETTINGS, &chosen("on", &order, "3")).await;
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
        post(&web, SETTINGS, &chosen("on", &order, hand_overs)).await;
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
