use super::*;
use crate::testing::rerun_alone;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const CHILD_TEST: &str = "inbox::tests::processes::serve_child";
const TIMEOUT: Duration = Duration::from_secs(60);

/// `nunchi inbox serve` reads its token from the real Keychain, so this process runs the same
/// router and server with a token in memory. It ends when the parent closes its stdin.
#[tokio::test]
#[ignore = "re-executed by the parent, which kills it"]
async fn serve_child() {
    let home = std::env::var_os("NUNCHI_SERVE_HOME").expect("only the parent test runs this");
    let home = PathBuf::from(home);
    let _still = freeze();
    let client = Client::new(nunchi_core::socket_path(&home));
    let (app, _, token) = test_router(client, rest(POLICY)).await;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    println!("ready {} {token}", listener.local_addr().unwrap());
    let parent_gone = spawn_blocking(|| std::io::stdin().read_line(&mut String::new()));
    serve::serve(listener, app, async {
        parent_gone.await.unwrap().unwrap();
    })
    .await;
}

struct Serve {
    child: Child,
    base: String,
    token: String,
}

impl Serve {
    async fn start(home: &std::path::Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD_TEST, "--ignored", "--nocapture"])
            .env("NUNCHI_SERVE_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut serve = Self {
            child,
            base: String::new(),
            token: String::new(),
        };
        let ready = spawn_blocking(move || {
            output.lines().find_map(|line| {
                // The test harness prints its own text ahead of ours on the same line.
                let line = line.unwrap();
                let (addr, token) = line.split_once("ready ")?.1.split_once(' ')?;
                Some((format!("http://{addr}"), token.to_owned()))
            })
        });
        (serve.base, serve.token) = tokio::time::timeout(TIMEOUT, ready)
            .await
            .expect("serve did not start")
            .unwrap()
            .expect("serve ended before it was ready");
        serve
    }

    fn post(&self, http: &reqwest::Client, path: &str) -> reqwest::RequestBuilder {
        http.post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
    }
}

impl Drop for Serve {
    /// SIGKILL: the process gets no chance to clean up.
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

#[tokio::test]
async fn killed_serve_leaves_the_daemon_answering_and_its_successor_finishes_the_task() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let hub = hub(dir.path());
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .unwrap();
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = tokio::join!(
        server.run(hub.clone(), async { shutdown.await.unwrap() }),
        async {
            let task = hub.submit("alpha", "work").await.unwrap();
            let url = format!("/v1/tasks/{}", task.id);
            let serve = Serve::start(dir.path()).await;
            let claim = serve
                .post(&http, &format!("{url}/claim"))
                .json(&json!({}))
                .send()
                .await
                .unwrap();
            assert_eq!(claim.status(), 200);
            drop(serve);

            let status = Client::new(socket).status(&task.id).await.unwrap();
            assert_eq!(status.state, TaskState::Working);

            let serve = Serve::start(dir.path()).await;
            let reply = serve
                .post(&http, &format!("{url}/reply"))
                .header(LEASE, &claim.headers()[LEASE])
                .json(&json!({"text":"done","final":true,"idempotency_key":"a"}))
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), 200);
            let done = hub.task(&task.id).await.unwrap();
            assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("done"));
            stop.send(()).unwrap();
        }
    );
    result.unwrap();
}

#[tokio::test]
async fn serve_reports_a_stopped_daemon_and_recovers_when_it_returns() {
    if rerun_alone() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    exercise(Client::new(socket.clone()), POLICY, async |p| {
        let count = async || {
            let response = p.get(COUNT).bearer_auth(&p.value).send().await.unwrap();
            let status = response.status().as_u16();
            (status, response.json::<Value>().await.unwrap())
        };
        for waiting in 1..=2 {
            let server = Server::bind(&socket).await.unwrap();
            let hub = hub(dir.path());
            let (stop, shutdown) = oneshot::channel();
            let (result, ()) = tokio::join!(
                server.run(hub.clone(), async { shutdown.await.unwrap() }),
                async {
                    hub.submit("alpha", "work").await.unwrap();
                    assert_eq!(count().await, (200, json!({"count":waiting})));
                    stop.send(()).unwrap();
                }
            );
            result.unwrap();
            let stopped = (503, json!({"error":"daemon unavailable"}));
            assert_eq!(count().await, stopped);
        }
    })
    .await;
}

fn hub(home: &std::path::Path) -> Arc<Hub> {
    let ledger = Ledger::open(&nunchi_core::ledger_path(home)).unwrap();
    let adapter = Adapter {
        id: "alpha".into(),
        policy: POLICY,
        check_in: None,
    };
    Arc::new(Hub::new(ledger, vec![Arc::new(adapter)]).unwrap())
}
