use super::*;
use crate::testing::freeze;
use nunchi_core::hub::Hub;
use nunchi_core::inbox::Policy;
use nunchi_core::ipc::Server;
use nunchi_core::ledger::Ledger;
use nunchi_providers::inbox::Inbox as Adapter;
use nunchi_providers::keychain::MemoryStore;
use serde_json::Value;
use tokio::sync::oneshot;

mod claims;
mod connections;
mod limits;
pub(super) mod logs;
mod mcp;
mod processes;
mod receipts;
mod reply_size;
mod requests;
mod task_id;

const PUBLIC: &str = "agent.example.org";
const POLICY: Policy = Policy {
    max_claims: 3,
    lease_secs: 600,
    expire_secs: 86400,
    max_reply_bytes: 6,
    max_task_chars: None,
};

struct Probe {
    http: reqwest::Client,
    base: String,
    issuer: Token,
    value: String,
}

impl Probe {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.get(format!("{}{path}", self.base))
    }
}

fn rest(policy: Policy) -> Settings {
    Settings {
        public_host: PUBLIC.into(),
        listen_port: 8787,
        policy,
        front_end: FrontEnd::Rest,
        approval: "ask first",
    }
}

async fn test_router(client: Client, settings: Settings) -> (Router, Token, String) {
    let store = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let token = Token::new("alpha".into(), store).unwrap();
    let app = router(token, settings, client).await.unwrap();
    (app, issuer, value)
}

#[tokio::test]
async fn launchd_job_fails_without_a_handover_instead_of_binding() {
    // Port 0 can always be bound, so only the handover can fail here.
    let err = listener(true, 0).await.unwrap_err();
    assert!(err.is::<std::io::Error>());
}

async fn exercise(client: Client, policy: Policy, scenario: impl AsyncFnOnce(Probe)) {
    exercise_with(client, rest(policy), scenario).await;
}

/// The clock stands still, so a slow machine never meets the server's deadlines.
async fn exercise_with(client: Client, settings: Settings, scenario: impl AsyncFnOnce(Probe)) {
    let _still = freeze();
    let (app, issuer, value) = test_router(client, settings).await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let probe = Probe {
        http: reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(1)
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        issuer,
        value,
    };
    let (stop, shutdown) = oneshot::channel();
    let server = serve::serve(listener, app, async { shutdown.await.unwrap() });
    tokio::join!(server, async {
        scenario(probe).await;
        stop.send(()).unwrap();
    });
}

#[tokio::test]
async fn service_probe_recognizes_a_working_inbox_and_nothing_else() {
    let probe = |base: &str| {
        let port = base.rsplit(':').next().unwrap().parse().unwrap();
        spawn_blocking(move || crate::service::inbox_answers(port))
    };
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(nunchi_core::socket_path(dir.path()));
    exercise(client, POLICY, async |p| {
        assert!(probe(&p.base).await.unwrap());
    })
    .await;
    let open = Router::new().fallback(async || "hello");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, shutdown) = oneshot::channel::<()>();
    let server = serve::serve(listener, open, async { shutdown.await.unwrap() });
    tokio::join!(server, async {
        assert!(!probe(&base).await.unwrap());
        stop.send(()).unwrap();
    });
}

#[tokio::test]
async fn ping_accepts_only_the_current_token_and_allowed_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(nunchi_core::socket_path(dir.path()));
    exercise(client, POLICY, async |p| {
        let new = p.issuer.issue(true, false).unwrap();
        let cached = p.get(PING).bearer_auth(&p.value).send().await.unwrap();
        assert_eq!(cached.status(), 200);
        tokio::time::advance(Duration::from_secs(30)).await;
        for path in [PING, COUNT] {
            for request in [p.get(path), p.get(path).bearer_auth(&p.value)] {
                assert_eq!(request.send().await.unwrap().status(), 401);
            }
        }
        for (host, status) in [
            ("localhost", 200),
            ("[::1]:8080", 200),
            (PUBLIC, 200),
            ("AGENT.EXAMPLE.org", 200),
            ("agent.example.org:443", 200),
            ("agent.example.org:444", 421),
            ("agent.example.org.evil", 421),
            ("localhost:99999", 421),
            ("localhost@evil", 421),
        ] {
            let response = p
                .get(PING)
                .header(HOST, host)
                .bearer_auth(&new)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{host}");
            if status == 200 {
                assert_eq!(response.json::<Value>().await.unwrap(), json!({"ok": true}));
            }
        }
        let missing = p.get("/v1/unknown").bearer_auth(&new).send().await.unwrap();
        assert_eq!(missing.status(), 404);
        let offline = p.get(COUNT).bearer_auth(&new).send().await.unwrap();
        assert_eq!(offline.status(), 503);
        assert!(offline.json::<Value>().await.unwrap()["error"].is_string());
    })
    .await;
}

#[tokio::test]
async fn count_reads_only_this_agents_still_submitted_tasks_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let path = nunchi_core::ledger_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let adapter = |id: &str| {
        Arc::new(Adapter {
            id: id.into(),
            policy: POLICY,
            check_in: None,
        })
    };
    let hub = Arc::new(
        Hub::new(
            Ledger::open(&path).unwrap(),
            vec![adapter("alpha"), adapter("beta")],
        )
        .unwrap(),
    );
    let other = hub.submit("beta", "other").await.unwrap();
    hub.submit("alpha", "pending").await.unwrap();
    let task = hub.submit("alpha", "next").await.unwrap();
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = tokio::join!(server.run(hub, async { shutdown.await.unwrap() }), async {
        exercise(Client::new(socket), POLICY, async |p| {
            let url = format!("{}/v1/tasks/{}", p.base, task.id);
            let post = |action: &str| p.http.post(format!("{url}/{action}")).bearer_auth(&p.value);
            assert_eq!(
                p.get(&format!("/v1/tasks/{}", other.id))
                    .bearer_auth(&p.value)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404
            );
            for expected in [2, 1] {
                if expected == 1 {
                    let claimed = post("claim").json(&json!({})).send().await.unwrap();
                    assert_eq!(claimed.status(), 200);
                    assert!(claimed.headers().contains_key(LEASE));
                    assert_eq!(claimed.json::<Value>().await.unwrap()["claims"], 1);
                }
                let response = p.get(COUNT).bearer_auth(&p.value).send().await.unwrap();
                assert_eq!(response.status(), 200);
                assert_eq!(
                    response.json::<Value>().await.unwrap(),
                    json!({"count": expected})
                );
            }
            assert_eq!(
                post("reply").body("plain").send().await.unwrap().status(),
                415
            );
            for (text, status) in [
                ("x".repeat(5000), 413),
                ("답변!".into(), 413),
                ("답변".into(), 200),
                ("답변!".into(), 200),
                ("x".repeat(5000), 413),
            ] {
                let res = post("reply")
                    .json(&json!({"text":text,"final":true,"idempotency_key":"a"}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(res.status(), status);
            }
        })
        .await;
        stop.send(()).unwrap();
    });
    result.unwrap();
}

#[tokio::test]
async fn duplicate_headers_methods_and_auth_limits() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        let valid = || p.get(PING).bearer_auth(&p.value);
        for (request, status) in [
            (valid().header(HOST, PUBLIC).header(HOST, PUBLIC), 421),
            (valid().bearer_auth(&p.value), 401),
            (p.get("/unknown"), 401),
            (
                p.http
                    .post(format!("{}{PING}", p.base))
                    .bearer_auth(&p.value),
                405,
            ),
            (
                p.http
                    .head(format!("{}{PING}", p.base))
                    .bearer_auth(&p.value),
                405,
            ),
        ] {
            assert_eq!(request.send().await.unwrap().status(), status);
        }
        for _ in 0..28 {
            assert_eq!(p.get(PING).send().await.unwrap().status(), 401)
        }
        assert_eq!(p.get(PING).send().await.unwrap().status(), 429);
    })
    .await;
}

#[tokio::test]
async fn only_one_bootstrap_request_can_receive_the_token() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        let path = p.issuer.issue(false, true).unwrap();
        tokio::time::advance(Duration::from_secs(30)).await;
        let fetch = || p.get(&path).header("x-nunchi-bootstrap", "1").send();
        assert_eq!(p.get(&path).send().await.unwrap().status(), 404);
        assert_eq!(
            p.http
                .head(format!("{}{path}", p.base))
                .header("x-nunchi-bootstrap", "1")
                .send()
                .await
                .unwrap()
                .status(),
            405
        );
        let (a, b) = tokio::join!(fetch(), fetch());
        let mut responses = [a.unwrap(), b.unwrap()];
        responses.sort_by_key(|r| r.status());
        let [first, second] = responses;
        assert_eq!(second.status(), 404);
        assert_eq!(first.status(), 200);
        assert_eq!(first.headers()["cache-control"], "no-store");
        assert!(
            first.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/plain")
        );
        assert!(first.text().await.unwrap() == p.value);
    })
    .await;
}
