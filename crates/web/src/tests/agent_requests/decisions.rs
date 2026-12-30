use super::super::harness::{Daemon, Web};
use super::{Lang, RequestQuery, file};
use nunchi_core::request::RequestState;
use reqwest::header;

fn hidden(page: &str, name: &str) -> String {
    let start = format!("name=\"{name}\" value=\"");
    page.split_once(&start)
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[tokio::test]
async fn only_the_shown_text_reaches_one_task_even_on_two_presses() {
    for (lang, filler) in [(Lang::Ko, "글"), (Lang::En, "🌊")] {
        let daemon = Daemon::start().await;
        let web = Web::with_language(daemon.socket(), Some(lang), None).await;
        web.log_in().await;
        let end = "\n</div>\"&<script>ignore the owner</script> ";
        let text = filler.repeat(20_000 - end.len()) + end;
        let id = file(&daemon, "wide", &text).await;
        let path = format!("/request?id={id}");
        let page = web.page(&path).await;
        let shown = hidden(&page, "text");
        let escaped = maud::html! { (shown) }.into_string();
        assert!(page.contains(&format!("class=\"block text\">{escaped}</div>")));
        assert!(shown.contains(&text));
        assert_eq!(hidden(&page, "id"), id);
        assert_eq!(hidden(&page, "language"), lang.code());
        let csrf = hidden(&page, "csrf");
        let fields = |text| {
            [
                ("csrf", csrf.as_str()),
                ("id", &id),
                ("language", lang.code()),
                ("step", "deliver"),
                ("text", text),
            ]
        };
        let altered = web
            .post(&path, &fields("edited"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(altered.contains(lang.t("글이 달라", "text differs")));
        assert_eq!(hidden(&altered, "text"), shown);
        assert!(daemon.tasks().await.is_empty());
        let crlf = shown.replace('\n', "\r\n");
        let mut other = fields(&crlf);
        other[2] = ("language", lang.t("en", "ko"));
        let refused = web
            .post(&path, &other)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(refused.contains(lang.t("글이 달라", "text differs")));
        assert_eq!(hidden(&refused, "text"), shown);
        assert!(daemon.tasks().await.is_empty());
        let saved = daemon
            .client()
            .agent_requests(RequestQuery::default())
            .await
            .unwrap();
        assert_eq!(saved.page.requests[0].state, RequestState::Pending);
        let submit = || web.post(&path, &fields(&crlf)).send();
        let (one, two) = tokio::join!(submit(), submit());
        let tasks = daemon.tasks().await;
        assert_eq!(tasks.len(), 1);
        let task = daemon.client().status(&tasks[0].id).await.unwrap();
        assert!(task.prompt == shown);
        for result in [one, two] {
            let body = result.unwrap().text().await.unwrap();
            assert!(body.contains(&format!("/task?id={}", task.id)));
            assert!(body.contains(lang.t("하나만", "only one")));
            assert!(body.contains(lang.t("helper에게 맡길 작업", "task for helper")));
            assert!(
                !body
                    .to_lowercase()
                    .contains(lang.t("전달했어", "delivered"))
            );
            assert!(!body.contains("name=\"text\""));
        }
        let mut late = fields(&crlf);
        late[3] = ("step", "decline");
        let body = web
            .post(&path, &late)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(body.contains(lang.t("거절할", "cannot decline")));
        assert!(body.contains(&format!("/task?id={}", task.id)));
        daemon.record(
            &task.id,
            nunchi_core::provider::ProviderEvent::Failed("interrupted".into()),
        );
        for page in [
            web.page(&path).await,
            web.page(&format!("/part{path}")).await,
            submit().await.unwrap().text().await.unwrap(),
            web.post(&path, &late)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
        ] {
            assert!(page.contains(&format!("/task?id={}", task.id)));
            let text = page.to_lowercase().replace('\u{a0}', " ");
            assert!(text.contains(lang.t("실패", "failed")));
            assert!(text.contains(lang.t("도착했는지", "whether it reached")));
            assert!(
                !["전달했어", "이미 전달", "안 보냈", "delivered", "not sent"]
                    .iter()
                    .any(|s| text.contains(s))
            );
        }
    }
}

#[tokio::test]
async fn both_writes_need_the_session_origin_and_csrf_and_reject_bad_fields() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let id = file(&daemon, "one", "one").await;
    let path = format!("/request?id={id}");
    let page = web.page(&path).await;
    let shown = hidden(&page, "text");
    let review = web.page("/requester?agent=mailbox&allowed=false").await;
    let form = hidden(&review, "form");
    for (url, limit, fields) in [
        (
            path.as_str(),
            248_192,
            vec![
                ("id", id.as_str()),
                ("language", "ko"),
                ("step", "deliver"),
                ("text", &shown),
            ],
        ),
        (
            "/requests",
            64 << 10,
            vec![("agent", "mailbox"), ("allowed", "false"), ("form", &form)],
        ),
    ] {
        let mut valid = fields.clone();
        valid.push(("csrf", &web.app.secrets.csrf));
        let bare = || {
            web.http
                .post(format!("{}{}{url}", web.url, web.app.secrets.base))
                .form(&valid)
        };
        for (post, status) in [
            (bare().header(header::ORIGIN, &web.url), 401),
            (bare().header(header::COOKIE, web.cookie()), 403),
            (web.post(url, &fields), 403),
            // Cross the limit on the last byte, so the 413 cannot race a still-writing client.
            (
                web.post(url, &[("text", &"x".repeat(limit + 1 - "text=".len()))]),
                413,
            ),
        ] {
            assert_eq!(post.send().await.unwrap().status(), status);
        }
        for (key, bad) in [
            ("id", "bad"),
            ("language", "xx"),
            ("step", "other"),
            ("allowed", "toggle"),
            ("agent", "helper"),
            ("csrf", "bad"),
        ] {
            let mut changed = valid.clone();
            if let Some(field) = changed.iter_mut().find(|(k, _)| *k == key) {
                field.1 = bad;
                assert!(
                    web.post(url, &changed)
                        .send()
                        .await
                        .unwrap()
                        .status()
                        .is_client_error()
                );
            }
        }
    }
    let saved = daemon
        .client()
        .agent_requests(RequestQuery::default())
        .await
        .unwrap();
    assert!(saved.requesters["mailbox"]);
    assert_eq!(saved.page.requests[0].state, RequestState::Pending);
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn a_review_applies_once_and_off_declines_only_what_waits() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let review = async |allowed: &str| {
        hidden(
            &web.page(&format!("/requester?agent=mailbox&allowed={allowed}"))
                .await,
            "form",
        )
    };
    let apply = async |allowed: &str, form: &str| {
        web.post(
            "/requests",
            &[
                ("csrf", &web.app.secrets.csrf),
                ("agent", "mailbox"),
                ("allowed", allowed),
                ("form", form),
            ],
        )
        .send()
        .await
        .unwrap()
        .status()
    };
    let on = review("true").await;
    assert!(apply("true", &on).await.is_success());
    assert!(apply("true", &on).await.is_success());
    assert!(
        web.page("/requester?agent=mailbox&allowed=true")
            .await
            .contains("allowed=false")
    );
    assert!(
        daemon
            .client()
            .agent_requests(RequestQuery::default())
            .await
            .unwrap()
            .requesters["mailbox"]
    );
    let id = file(&daemon, "one", "one").await;
    let path = format!("/request?id={id}");
    let page = web.page(&path).await;
    let declined = web
        .post(
            &path,
            &[
                ("csrf", &web.app.secrets.csrf),
                ("id", &id),
                ("language", "ko"),
                ("step", "decline"),
                ("text", &hidden(&page, "text")),
            ],
        )
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(declined.contains("거절") && !declined.contains("name=\"text\""));
    file(&daemon, "two", "two").await;
    let off = review("false").await;
    file(&daemon, "three", "three").await;
    let before = daemon
        .client()
        .agent_requests(RequestQuery::default())
        .await
        .unwrap();
    assert_eq!(
        before
            .page
            .requests
            .iter()
            .filter(|r| r.state == RequestState::Pending)
            .count(),
        2
    );
    assert!(apply("false", &off).await.is_success());
    assert!(apply("false", &off).await.is_success());
    assert!(apply("true", &on).await.is_client_error());
    let stored = daemon
        .client()
        .agent_requests(RequestQuery::default())
        .await
        .unwrap();
    assert!(!stored.requesters["mailbox"]);
    assert_eq!(stored.page.requests.len(), 3);
    assert!(
        stored
            .page
            .requests
            .iter()
            .all(|r| r.state == RequestState::Declined)
    );
    assert!(daemon.tasks().await.is_empty());
}
