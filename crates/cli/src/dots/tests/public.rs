use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, Response, Url, redirect::Policy};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::net::TcpStream;
use std::process::Stdio;
use std::time::{Duration, Instant};

mod fixture;
use fixture::Bridge;

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .redirect(Policy::none())
}

impl Bridge {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    async fn private_status(&self) -> reqwest::Result<reqwest::StatusCode> {
        Ok(client()
            .unix_socket(self.socket.clone())
            .build()?
            .get("http://localhost/api/subscriptions")
            .send()
            .await?
            .status())
    }

    fn connect(&self) -> TcpStream {
        TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_secs(3))
            .unwrap()
    }
}

mod retention;

#[test]
fn request_deadline_preserves_complete_responses_and_bounds_stalled_writes() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the python of a dots-bridge@46010a7 venv");
        return;
    };
    let result = std::process::Command::new(python)
        .args(["-IB", "src/dots/tests/public/deadlines.py"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn full_tcp_listener_still_serves_private_api() {
    let Some(bridge) = Bridge::start().await else {
        return;
    };
    // Some terminals also cap the client process at 256 descriptors.
    let soft = rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
    let count = if soft.is_some_and(|n| n < 512) {
        80
    } else {
        300
    };
    let mut held: Vec<_> = (0..count).map(|_| bridge.connect()).collect();
    let last = held.last_mut().unwrap();
    last.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let closed = last.read(&mut [0]);
    let private = bridge.private_status().await;
    eprintln!("held={count} soft=256 last={closed:?} unix={private:?}");
    assert_eq!(private.unwrap(), 401);
    assert_eq!(closed.unwrap(), 0);
    let mut admitted = 0;
    for stream in &mut held {
        stream.set_nonblocking(true).unwrap();
        match stream.read(&mut [0]) {
            Ok(0) => (),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => admitted += 1,
            other => panic!("unexpected TCP result: {other:?}"),
        }
    }
    eprintln!("held={count} open={admitted}");
    assert_eq!(admitted, 64);
}

#[tokio::test]
async fn partial_headers_and_body_expire() {
    let Some(bridge) = Bridge::start().await else {
        return;
    };
    let start = Instant::now();
    let mut headers = bridge.connect();
    headers.write_all(b"GET /health HTTP/1.1\r\n").unwrap();
    let mut body = bridge.connect();
    body.write_all(b"POST /token HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\na")
        .unwrap();
    std::thread::scope(|scope| {
        for mut stream in [headers, body] {
            scope.spawn(move || {
                stream
                    .set_read_timeout(Some(
                        Duration::from_secs(19).saturating_sub(start.elapsed()),
                    ))
                    .unwrap();
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                assert!(start.elapsed() >= Duration::from_secs(14));
            });
        }
    });
}

#[tokio::test]
async fn only_unix_routes_to_application_api() {
    let Some(bridge) = Bridge::start().await else {
        return;
    };
    let http = client().build().unwrap();
    assert_eq!(bridge.private_status().await.unwrap(), 401);
    for (path, status) in [
        ("/api/subscriptions", 404),
        ("/.well-known/oauth-authorization-server", 200),
    ] {
        assert_eq!(
            http.get(bridge.url(path)).send().await.unwrap().status(),
            status
        );
    }
    for (path, status) in [("/mcp-other", 404), ("/mcp", 400)] {
        assert_eq!(
            http.get(bridge.url(path))
                .header("Host", "other.example")
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
}

fn location(reply: &Response) -> Url {
    assert!(reply.status().is_redirection(), "{}", reply.status());
    Url::parse(reply.headers()["location"].to_str().unwrap()).unwrap()
}

#[tokio::test]
async fn consent_pkce_and_revocation_gate_mcp() {
    let Some(bridge) = Bridge::start().await else {
        return;
    };
    let http = client().build().unwrap();
    let mcp = || {
        http.post(bridge.url("/mcp"))
            .header("Accept", "application/json, text/event-stream")
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
    };
    assert_eq!(mcp().send().await.unwrap().status(), 401);
    assert_eq!(
        mcp().bearer_auth("invalid").send().await.unwrap().status(),
        401
    );
    let mut random = [0; 32];
    getrandom::fill(&mut random).unwrap();
    let verifier = URL_SAFE_NO_PAD.encode(random);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let callback = "https://client.example/cb";
    let mut url = Url::parse(&bridge.url("/authorize")).unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", "dots-bridge"),
        ("redirect_uri", callback),
        ("response_type", "code"),
        ("resource", "https://test.example/mcp"),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
        ("scope", "events:read messages:reply"),
    ]);
    let auth = http.get(url).send().await.unwrap();
    let redirect = location(&auth);
    let id = redirect
        .query_pairs()
        .find(|(k, _)| k == "request_id")
        .unwrap()
        .1;
    let page = http
        .get(bridge.url(&format!("/consent?request_id={id}")))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    let cookie = page.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let consent = |origin: &str, key: &str| {
        http.post(bridge.url("/consent"))
            .header("Cookie", cookie)
            .header("Origin", origin)
            .form(&[("request_id", id.as_ref()), ("owner_key", key)])
    };
    let origin = "https://test.example";
    let owner = bridge.keys.owner();
    assert_eq!(
        consent(origin, "invalid").send().await.unwrap().status(),
        403
    );
    assert_eq!(
        consent("https://other.example", owner)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let granted = location(&consent(origin, owner).send().await.unwrap());
    let code = granted.query_pairs().find(|(k, _)| k == "code").unwrap().1;
    let exchange = |proof: &str| {
        http.post(bridge.url("/token")).form(&[
            ("client_id", "dots-bridge"),
            ("redirect_uri", callback),
            ("grant_type", "authorization_code"),
            ("code", code.as_ref()),
            ("code_verifier", proof),
            ("resource", "https://test.example/mcp"),
        ])
    };
    assert_eq!(
        exchange(&"x".repeat(43)).send().await.unwrap().status(),
        401
    );
    let issued = exchange(&verifier).send().await.unwrap();
    assert_eq!(issued.status(), 200);
    let data: serde_json::Value = issued.json().await.unwrap();
    let token = data["access_token"].as_str().unwrap();
    assert_eq!(exchange(&verifier).send().await.unwrap().status(), 401);
    assert_eq!(mcp().bearer_auth(token).send().await.unwrap().status(), 200);
    let revoke = http
        .post(bridge.url("/revoke"))
        .form(&[("client_id", "dots-bridge"), ("token", token)])
        .send()
        .await
        .unwrap();
    assert_eq!(revoke.status(), 200);
    assert_eq!(mcp().bearer_auth(token).send().await.unwrap().status(), 401);
}
