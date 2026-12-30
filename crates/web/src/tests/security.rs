//! Who gets in.

use reqwest::header;

use super::harness::{Daemon, Web};
use crate::{bind, login_url};

const PRIVATE: [&str; 27] = [
    "/room?id=x",
    "/room/relay?id=x",
    "/room/stop?id=x",
    "/room/new",
    "/room/edit?id=x",
    "/rooms",
    "/part/room?id=x",
    "/part/rooms",
    "/chat",
    "/tasks",
    "/task?id=x",
    "/approvals",
    "/requests",
    "/requester?agent=mailbox&allowed=true",
    "/request?id=00000000-0000-0000-0000-000000000001",
    "/part/requests",
    "/part/request?id=00000000-0000-0000-0000-000000000001",
    "/search?q=x",
    "/part/search?q=x",
    "/part/nav?at=chat",
    "/part/agents",
    "/part/chat",
    "/part/tasks",
    "/part/task?id=x",
    "/part/approvals",
    "/app.js",
    "/htmx.js",
];

#[tokio::test]
async fn listens_on_loopback_only_and_names_a_busy_port() {
    let first = bind(0, crate::Lang::En).await.unwrap();
    let address = first.local_addr().unwrap();
    assert!(address.ip().is_loopback());
    let busy = bind(address.port(), crate::Lang::En).await.unwrap_err();
    assert!(busy.to_string().contains("already in use"), "{busy}");
}

#[test]
fn login_code_travels_in_the_fragment() {
    assert_eq!(login_url(4321, "abc"), "http://127.0.0.1:4321/#abc");
}

#[tokio::test]
async fn refuses_every_other_host_name() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let port = web.url.rsplit(':').next().unwrap();
    for host in [
        format!("localhost:{port}"),
        format!("evil.example:{port}"),
        "127.0.0.1".to_owned(),
        "127.0.0.1:1".to_owned(),
    ] {
        let response = web
            .get("/chat")
            .header(header::HOST, &host)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 421, "{host}");
    }
}

#[tokio::test]
async fn refuses_posts_without_this_origin_and_cross_site_requests() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    let bare = web
        .http
        .post(format!("{}/login", web.url))
        .body(web.code.clone());
    assert_eq!(bare.send().await.unwrap().status(), 403);
    for origin in ["null", "http://evil.example", "http://127.0.0.1:1"] {
        let request = web
            .http
            .post(format!("{}/login", web.url))
            .header(header::ORIGIN, origin)
            .body(web.code.clone());
        assert_eq!(request.send().await.unwrap().status(), 403, "{origin}");
    }
    // None of those spent the code.
    web.log_in().await;
    let form = web.form().await;
    let csrf = web.app.secrets.csrf.clone();
    let fields = [
        ("csrf", csrf.as_str()),
        ("form", &form),
        ("agent", "helper"),
        ("prompt", "x"),
    ];
    let foreign = web
        .http
        .post(format!("{}{}/send", web.url, web.app.secrets.base))
        .header(header::COOKIE, web.cookie())
        .form(&fields);
    assert_eq!(foreign.send().await.unwrap().status(), 403);
    for site in ["cross-site", "same-site"] {
        let post = web.post_form(&fields).header("sec-fetch-site", site);
        assert_eq!(post.send().await.unwrap().status(), 403, "{site}");
        let get = web.get("/chat").header("sec-fetch-site", site);
        assert_eq!(get.send().await.unwrap().status(), 403, "{site}");
    }
    for site in ["same-origin", "none"] {
        let get = web.get("/chat").header("sec-fetch-site", site);
        assert_eq!(get.send().await.unwrap().status(), 200, "{site}");
    }
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn code_buys_one_strict_http_only_cookie_once() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    let response = web.login_request(&web.code).send().await.unwrap();
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    for part in [
        "HttpOnly",
        "SameSite=Strict",
        &format!("Path={}", web.app.secrets.base),
    ] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert_eq!(response.text().await.unwrap(), web.app.secrets.base);
    let again = web.login_request(&web.code).send().await.unwrap();
    assert_eq!(again.status(), 401);
    assert!(!again.headers().contains_key(header::SET_COOKIE));
}

#[tokio::test]
async fn wrong_codes_do_not_lock_the_owner_out() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    for _ in 0..50 {
        assert_eq!(
            web.login_request("guess").send().await.unwrap().status(),
            401
        );
    }
    web.log_in().await;
}

#[tokio::test]
async fn nothing_behind_the_login_answers_without_the_session() {
    let mut daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    // Before the code is used, not even the right cookie value opens anything.
    assert_eq!(web.get("/chat").send().await.unwrap().status(), 401);
    web.log_in().await;
    let anonymous = async |path: &str, cookie: Option<String>| {
        let mut request = web
            .http
            .get(format!("{}{}{path}", web.url, web.app.secrets.base));
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let response = request.send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    };
    let wrong = format!("{}={}", web.app.secrets.cookie, "0".repeat(64));
    let mut with_daemon = Vec::new();
    for path in PRIVATE {
        for cookie in [None, Some(wrong.clone())] {
            let answer = anonymous(path, cookie).await;
            assert_eq!(answer.0, 401, "{path}");
            with_daemon.push(answer);
        }
    }
    // Nor does anything get sent without it.
    let send = web
        .http
        .post(format!("{}{}/send", web.url, web.app.secrets.base))
        .header(header::ORIGIN, &web.url)
        .form(&[
            ("csrf", web.app.secrets.csrf.as_str()),
            ("form", "x"),
            ("agent", "helper"),
            ("prompt", "x"),
        ]);
    assert_eq!(send.send().await.unwrap().status(), 401);
    assert!(daemon.tasks().await.is_empty());
    daemon.stop().await;
    let mut without_daemon = Vec::new();
    for path in PRIVATE {
        for cookie in [None, Some(wrong.clone())] {
            without_daemon.push(anonymous(path, cookie).await);
        }
    }
    assert_eq!(with_daemon, without_daemon);
}
