use super::*;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::Server;
use nunchi_core::ledger::Ledger;
use nunchi_core::provider::ProviderEvent;
use nunchi_providers::keychain::MemoryStore;
use serde_json::Value;
use tokio::sync::oneshot;

const PUBLIC: &str = "agent.example.org";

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

async fn exercise(client: Client, scenario: impl AsyncFnOnce(Probe)) {
    let store = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false).unwrap();
    let token = Token::new("alpha".into(), store).unwrap();
    let app = router(token, PUBLIC.into(), client).await.unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let probe = Probe {
        http: reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(1)
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        issuer,
        value,
    };
    let (stop, shutdown) = oneshot::channel();
    let server =
        axum::serve(listener, app).with_graceful_shutdown(async { shutdown.await.unwrap() });
    let (result, ()) = tokio::join!(async { server.await }, async {
        scenario(probe).await;
        stop.send(()).unwrap();
    });
    result.unwrap();
}

#[tokio::test]
async fn ping_accepts_only_the_current_token_and_allowed_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(nunchi_core::socket_path(dir.path()));
    exercise(client, async |p| {
        let new = p.issuer.issue(true).unwrap();
        for path in [PING, COUNT] {
            for request in [p.get(path), p.get(path).bearer_auth(&p.value)] {
                assert_eq!(request.send().await.unwrap().status(), 401);
            }
        }
        for (host, status) in [
            ("localhost", 200),
            ("[::1]:8080", 200),
            (PUBLIC, 200),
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
        let missing = p.get("/v1/inbox").bearer_auth(&new).send().await.unwrap();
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
    let hub = Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![]).unwrap());
    // Seed after Hub startup, which reconciles unfinished tasks from a previous run.
    let ledger = Ledger::open(&path).unwrap();
    ledger.create_task("beta", "other").unwrap();
    ledger.create_task("alpha", "pending").unwrap();
    let task = ledger.create_task("alpha", "next").unwrap();
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = tokio::join!(server.run(hub, async { shutdown.await.unwrap() }), async {
        exercise(Client::new(socket), async |p| {
            for expected in [2, 1] {
                if expected == 1 {
                    ledger.record(&task.id, &ProviderEvent::Delivered).unwrap();
                }
                let response = p.get(COUNT).bearer_auth(&p.value).send().await.unwrap();
                assert_eq!(response.status(), 200);
                assert_eq!(
                    response.json::<Value>().await.unwrap(),
                    json!({"count": expected})
                );
            }
        })
        .await;
        stop.send(()).unwrap();
    });
    result.unwrap();
}
