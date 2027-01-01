//! A room shows and sends only its own, and its forms change nothing they should not.

use nunchi_core::provider::ProviderEvent;
use nunchi_core::room::{Room, RoomQuery};
use reqwest::{Response, header, redirect};

use super::harness::{Daemon, HOSTILE, Web, unanswering};
use crate::Lang;

pub(super) async fn start(lang: Lang) -> (Daemon, Web) {
    let daemon = Daemon::start().await;
    let mut web = Web::with_language(daemon.socket(), Some(lang), None).await;
    // What a form answers with is looked at before it is followed.
    web.http = reqwest::Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .build()
        .unwrap();
    web.log_in().await;
    (daemon, web)
}

async fn rooms(daemon: &Daemon, archived: bool) -> Vec<Room> {
    let query = RoomQuery {
        archived,
        ..Default::default()
    };
    daemon.client().rooms(query).await.unwrap().rooms
}

/// The value of the hidden field `name` on a page.
pub(super) fn field(page: &str, name: &str) -> String {
    let (_, rest) = page.split_once(&format!(r#"name="{name}""#)).unwrap();
    let (_, rest) = rest.split_once(r#"value=""#).unwrap();
    rest.split_once('"').unwrap().0.to_owned()
}

pub(super) async fn post(web: &Web, path: &str, fields: &[(&str, &str)]) -> Response {
    let csrf = web.app.secrets.csrf.clone();
    let mut all = vec![("csrf", csrf.as_str())];
    all.extend(fields);
    web.post(path, &all).send().await.unwrap()
}

/// Sends from the room's own page, as its form does.
async fn send_in(web: &Web, room: &str, agent: &str, prompt: &str) -> String {
    let page = web.page(&format!("/room?id={room}")).await;
    let (form, room) = (field(&page, "form"), field(&page, "room"));
    let fields = [
        ("form", form.as_str()),
        ("agent", agent),
        ("prompt", prompt),
        ("room", &room),
    ];
    post(web, "/send", &fields).await.text().await.unwrap()
}

#[tokio::test]
async fn a_room_shows_only_what_was_sent_from_it() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &["helper"]).await;
    daemon.room("work", "Work", &["helper"]).await;
    let mine = daemon.ask_in("trip", "helper", "find a hotel").await;
    daemon.record(&mine.id, ProviderEvent::Progress("looking".into()));
    let other = daemon.ask_in("work", "helper", "write minutes").await;
    daemon.record(&other.id, ProviderEvent::Reply("minutes written".into()));
    daemon.ask("helper", "outside any room").await;

    for path in ["/room?id=trip", "/part/room?id=trip"] {
        let body = web.page(path).await;
        assert!(body.contains("find a hotel") && body.contains("looking"));
        assert!(body.contains(&format!("open-{}", mine.id)), "unfinished");
        assert!(!body.contains("minutes") && !body.contains("outside any room"));
        assert!(!body.contains("event-room-"), "a room links to itself");
    }
    let all = web.page("/part/chat").await;
    for text in ["find a hotel", "minutes written", "outside any room"] {
        assert!(all.contains(text), "{text}");
    }
    // Two messages from each room, none for the task outside them.
    assert_eq!(all.matches("event-room-").count(), 4);
    let base = &web.app.secrets.base;
    let link = format!(r#"href="{base}/room?id=trip""#);
    assert!(all.contains(&link) && all.contains("Room: Busan trip"));
    let detail = web.page(&format!("/task?id={}", mine.id)).await;
    assert!(detail.contains(&format!(r#"id="task-room" {link}"#)));
    assert!(
        web.page("/room?id=nowhere")
            .await
            .contains("Room not found")
    );
}

#[tokio::test]
async fn a_room_sends_to_its_own_assistants_in_their_order() {
    let (daemon, web) = start(Lang::Ko).await;
    daemon.room("trip", "여행", &["mailbox", "helper"]).await;
    daemon.room("solo", "혼자", &["helper"]).await;
    let choices = web.page("/part/agents?room=trip").await;
    let place = |id: &str| choices.find(&format!(r#"value="{id}""#)).unwrap();
    assert!(place("mailbox") < place("helper"));
    assert_eq!(choices.matches(r#"type="checkbox""#).count(), 2);
    let page = web.page("/room?id=trip").await;
    assert!(
        page.contains("mailbox</strong> · "),
        "the slow-reply notice"
    );

    assert!(
        send_in(&web, "trip", "mailbox", "숙소 찾아 줘")
            .await
            .contains("맡겼어.")
    );
    let refused = send_in(&web, "solo", "mailbox", "다른 일").await;
    assert!(refused.contains("이 비서는 이 방에 없어"), "{refused}");
    let tasks = daemon.tasks().await;
    assert_eq!(tasks.len(), 1);
    let sent = daemon.client().status(&tasks[0].id).await.unwrap();
    assert_eq!(sent.room.unwrap().id, "trip");
    // Turning the route off is said in the rooms it matters to.
    daemon
        .client()
        .disable_route("mailbox", "suspended")
        .await
        .unwrap();
    assert!(
        web.page("/part/room?id=trip")
            .await
            .contains("nunchi route enable mailbox")
    );
    assert!(
        !web.page("/part/room?id=solo")
            .await
            .contains("nunchi route enable")
    );
}

#[tokio::test]
async fn an_archived_room_can_be_read_and_restored_but_takes_no_task() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &["helper"]).await;
    daemon.ask_in("trip", "helper", "find a hotel").await;
    // A page opened before the room was archived still has its form.
    let open = web.page("/room?id=trip").await;
    let form = field(&open, "form");
    let archived = post(&web, "/room?id=trip", &[("archived", "true")]).await;
    assert_eq!(archived.status(), 303);

    let page = web.page("/room?id=trip").await;
    assert!(page.contains("find a hotel") && page.contains("Restore"));
    assert!(!page.contains(r#"id="composer""#) && !page.contains("/room/edit"));
    assert!(!page.contains("nav-room-trip"));
    assert!(
        web.page("/rooms?archived=true")
            .await
            .contains("Busan trip")
    );
    assert!(!web.page("/part/rooms").await.contains("Busan trip"));
    let late = [
        ("form", form.as_str()),
        ("agent", "helper"),
        ("prompt", "late"),
        ("room", "trip"),
    ];
    let late = post(&web, "/send", &late).await.text().await.unwrap();
    assert!(
        late.contains("Not sent.") && late.contains("Restore it first"),
        "{late}"
    );
    assert_eq!(daemon.tasks().await.len(), 1);
    let edit = web.get("/room/edit?id=trip").send().await.unwrap();
    assert_eq!(edit.status(), 303);

    post(&web, "/room?id=trip", &[("archived", "false")]).await;
    assert!(
        send_in(&web, "trip", "helper", "again")
            .await
            .contains("Sent.")
    );
}

#[tokio::test]
async fn submitting_the_form_for_a_new_room_twice_makes_one_room() {
    let (daemon, web) = start(Lang::Ko).await;
    let page = web.page("/room/new").await;
    assert!(page.contains("nunchi 안에서만 작업을 나눠"));
    let id = field(&page, "id");
    let fields = [
        ("id", id.as_str()),
        ("name", " 부산 여행 "),
        ("agent", "mailbox"),
        ("agent", "helper"),
    ];
    let (one, two) = tokio::join!(
        post(&web, "/room/new", &fields),
        post(&web, "/room/new", &fields)
    );
    for answer in [one, two] {
        assert_eq!(answer.status(), 303);
        let to = answer.headers()[header::LOCATION].to_str().unwrap();
        assert_eq!(to, format!("{}/room?id={id}", web.app.secrets.base));
    }
    let made = rooms(&daemon, false).await;
    assert_eq!(made.len(), 1);
    assert_eq!(
        (made[0].name.as_str(), made[0].agents.as_slice()),
        ("부산 여행", &["mailbox".to_owned(), "helper".into()][..])
    );
}

#[tokio::test]
async fn uncertain_room_commit_does_not_claim_a_refusal() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("commit.sock");
    super::harness::answering(
        &socket,
        "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"ledger commit outcome unknown: full\"}}\n",
    );
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let fields = [("id", "new"), ("name", "typed"), ("agent", "helper")];
    let response = post(&web, "/room/new", &fields).await;
    assert_eq!(response.status(), 422);
    let body = response.text().await.unwrap();
    assert!(body.contains("Could not confirm whether the change was saved"));
    assert!(!body.contains("The daemon refused"));
    assert!(body.contains(r#"value="typed" required"#));
}

#[tokio::test]
async fn a_refused_form_says_why_and_keeps_what_was_typed() {
    let (mut daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &["helper"]).await;
    for path in ["/room/new", "/room/edit?id=trip"] {
        for (fields, why) in [
            (vec![("id", "new"), ("name", "typed")], "Choose 1 to 10"),
            (
                vec![("id", "new"), ("name", " "), ("agent", "mailbox")],
                "Enter a name",
            ),
            (
                vec![("id", "new"), ("name", "typed"), ("agent", "nobody")],
                "unknown agent",
            ),
        ] {
            let refused = post(&web, path, &fields).await;
            assert_eq!(refused.status(), 422);
            let body = refused.text().await.unwrap();
            assert!(body.contains(why), "{path}: {why}");
            let name = fields[1].1;
            assert!(
                body.contains(&format!(r#"value="{name}" required"#)),
                "{path}"
            );
            if let Some((_, agent)) = fields.get(2) {
                assert!(
                    body.contains(&format!(r#"value="{agent}" checked"#)),
                    "{path}"
                );
            }
        }
    }
    daemon.stop().await;
    let fields = [("id", "new"), ("name", "typed"), ("agent", "helper")];
    let off = post(&web, "/room/new", &fields).await.text().await.unwrap();
    assert!(off.contains("Not saved.") && off.contains(r#"value="typed" required"#));
    daemon.restart().await;
    let kept = rooms(&daemon, false).await;
    assert_eq!((kept.len(), kept[0].name.as_str()), (1, "Busan trip"));
}

#[tokio::test]
async fn room_forms_need_the_session_the_origin_and_the_token() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &["helper"]).await;
    let csrf = web.app.secrets.csrf.clone();
    let wrong = "0".repeat(64);
    for (path, field) in [
        ("/room/new", ("id", "made")),
        ("/room/edit?id=trip", ("id", "trip")),
        ("/room?id=trip", ("archived", "true")),
    ] {
        let fields = |csrf| {
            [
                ("csrf", csrf),
                field,
                ("name", "changed"),
                ("agent", "mailbox"),
            ]
        };
        let url = format!("{}{}{path}", web.url, web.app.secrets.base);
        let bare = || web.http.post(&url).form(&fields(&csrf));
        for (request, status) in [
            (bare().header(header::ORIGIN, &web.url), 401),
            (bare().header(header::COOKIE, web.cookie()), 403),
            (web.post(path, &fields(&wrong)), 403),
            (
                web.post(path, &fields(&csrf)[1..]),
                if path == "/room?id=trip" { 422 } else { 403 },
            ),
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
            (web.post(path, &[("name", &*"a".repeat(70_000))]), 413),
        ] {
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status(), status, "{path}");
            assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
    let kept = rooms(&daemon, false).await;
    assert_eq!((kept.len(), kept[0].name.as_str()), (1, "Busan trip"));
    assert_eq!(kept[0].agents, ["helper"]);
    assert!(rooms(&daemon, true).await.is_empty());
}

#[tokio::test]
async fn the_same_text_is_asked_about_across_rooms_and_all_chats() {
    let (daemon, web) = start(Lang::En).await;
    daemon.room("trip", "Busan trip", &["helper"]).await;
    daemon.room("work", "Work", &["helper"]).await;
    assert!(
        send_in(&web, "trip", "helper", "once")
            .await
            .contains("Sent.")
    );
    assert!(
        send_in(&web, "work", "helper", "once")
            .await
            .contains("data-question")
    );
    let form = web.form().await;
    let elsewhere = web.send(&form, "helper", "once").await;
    assert!(elsewhere.text().await.unwrap().contains("data-question"));
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn a_hostile_room_name_is_only_text_and_approvals_stay_out_of_the_room() {
    for lang in [Lang::Ko, Lang::En] {
        let (daemon, web) = start(lang).await;
        let name: String = HOSTILE.chars().take(80).collect();
        daemon.room("evil", &name, &[HOSTILE, "helper"]).await;
        daemon.room("old", &name, &[HOSTILE]).await;
        daemon.archive("old").await;
        let task = daemon.ask_in("evil", HOSTILE, "buy it").await;
        daemon.approval(&task, "key-1", "code 482913 please", "option-771");
        for path in [
            "/room?id=evil".to_owned(),
            "/part/room?id=evil".into(),
            "/room?id=old".into(),
            "/room/edit?id=evil".into(),
            "/rooms".into(),
            "/part/rooms?archived=true".into(),
            "/part/nav?at=room&room=evil".into(),
            "/part/chat".into(),
            format!("/part/task?id={}", task.id),
        ] {
            let body = web.page(&path).await;
            assert!(body.contains("&lt;script&gt;alert(1)"), "{path}");
            for raw in [
                "<script>alert",
                "<img src=x",
                "<div hx-get=\"/evil",
                "\"'><",
            ] {
                assert!(!body.contains(raw), "{path} has {raw}");
            }
            let allowed = path.starts_with("/part/task?");
            for secret in ["482913", "option-771"] {
                assert_eq!(body.contains(secret), allowed, "{path}");
            }
        }
    }
}

#[tokio::test]
async fn a_daemon_that_does_not_know_rooms_still_shows_the_chats() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("old.sock");
    let _asked = unanswering(&socket, |line| {
        assert!(
            !line.contains("room_id") || line.contains(r#""op":"rooms""#),
            "{line}"
        );
        Some(if line.contains(r#""op":"rooms""#) {
            "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"malformed request: unknown variant `rooms`\"}}\n"
        } else if line.contains(r#""op":"tasks""#) {
            "{\"v\":3,\"body\":{\"type\":\"tasks\",\"data\":{\"tasks\":[],\"next\":null}}}\n"
        } else if line.contains(r#""op":"agents""#) {
            "{\"v\":3,\"body\":{\"type\":\"agents\",\"data\":[]}}\n"
        } else if line.contains(r#""op":"routes""#) {
            "{\"v\":3,\"body\":{\"type\":\"routes\",\"data\":[]}}\n"
        } else if line.contains(r#""op":"approvals""#) {
            "{\"v\":3,\"body\":{\"type\":\"approval_summaries\",\"data\":[]}}\n"
        } else {
            "{\"v\":3,\"body\":{\"type\":\"history\",\"data\":[]}}\n"
        })
    });
    let web = Web::with_language(socket, Some(Lang::En), None).await;
    web.log_in().await;
    let chats = web.page("/chat").await;
    assert!(chats.contains("No messages yet") && chats.contains("Room list unavailable"));
    for path in ["/part/room?id=x", "/part/rooms"] {
        assert!(web.page(path).await.contains("daemon is too old"), "{path}");
    }
}
