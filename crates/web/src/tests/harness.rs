use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::inbox::{Action, Policy};
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    ApprovalKind, Capabilities, Delivery, Task, TaskQuery, TaskSummary, Transport,
};
use nunchi_core::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent,
};
use reqwest::{RequestBuilder, Response, header};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::{App, router, serve};

/// Breaks out of text and of quoted attributes, and would make htmx fetch something.
pub const HOSTILE: &str = r#"<script>alert(1)</script>"'><img src=x onerror=alert(2)><div hx-get="/evil" hx-trigger="load">"#;

struct Fake {
    id: &'static str,
    inbox: bool,
}

#[async_trait]
impl Provider for Fake {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: if self.inbox {
                Delivery::Inbound
            } else {
                Delivery::Sync
            },
            transport: Transport::Private,
            wakeable: !self.inbox,
            files: false,
            approvals: true,
        }
    }

    fn inbox(&self) -> Option<Policy> {
        self.inbox.then_some(Policy {
            max_claims: 1,
            // The lease is over as soon as it starts, so the next action fails the task.
            lease_secs: 0,
            expire_secs: 3600,
            max_reply_bytes: 1024,
            max_task_chars: None,
        })
    }

    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        Ok(())
    }
}

pub struct Daemon {
    home: tempfile::TempDir,
    stop: Option<oneshot::Sender<()>>,
    run: Option<JoinHandle<()>>,
}

impl Daemon {
    pub async fn start() -> Self {
        let mut daemon = Self {
            home: tempfile::tempdir().unwrap(),
            stop: None,
            run: None,
        };
        daemon.restart().await;
        daemon
    }

    pub async fn restart(&mut self) {
        let ledger = Ledger::open(&self.home.path().join("ledger.db")).unwrap();
        let providers: Vec<Arc<dyn Provider>> = vec![
            Arc::new(Fake {
                id: "helper",
                inbox: false,
            }),
            Arc::new(Fake {
                id: "mailbox",
                inbox: true,
            }),
            Arc::new(Fake {
                id: HOSTILE,
                inbox: false,
            }),
        ];
        let hub = Arc::new(Hub::new(ledger, providers).unwrap());
        let server = Server::bind(&self.socket()).await.unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        self.stop = Some(stop);
        self.run = Some(tokio::spawn(async move {
            server
                .run(hub, async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        }));
    }

    pub async fn stop(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        self.run.take().unwrap().await.unwrap();
    }

    pub fn socket(&self) -> PathBuf {
        self.home.path().join("nunchi.sock")
    }

    pub fn client(&self) -> Client {
        Client::new(self.socket())
    }

    /// Records what an agent would report, synchronously.
    pub fn record(&self, task_id: &str, event: ProviderEvent) {
        Ledger::open(&self.home.path().join("ledger.db"))
            .unwrap()
            .record(task_id, &event)
            .unwrap();
    }

    pub async fn ask(&self, agent: &str, prompt: &str) -> Task {
        self.client().ask(agent, prompt).await.unwrap()
    }

    pub async fn tasks(&self) -> Vec<TaskSummary> {
        let query = TaskQuery {
            limit: 200,
            ..Default::default()
        };
        self.client().tasks(query).await.unwrap().tasks
    }

    pub fn approval(&self, task: &Task, key: &str, question: &str, option: &str) {
        self.record(
            &task.id,
            ProviderEvent::Approval(ApprovalRequest {
                key: key.into(),
                kind: ApprovalKind::Otp,
                question: question.into(),
                options: vec![option.into()],
            }),
        );
    }

    /// A task the mailbox agent picked up and then lost.
    pub async fn lost_task(&self, prompt: &str) -> Task {
        let task = self.ask("mailbox", prompt).await;
        let client = self.client();
        client
            .inbox("mailbox", Action::Claim(task.id.clone()))
            .await
            .unwrap();
        client.inbox("mailbox", Action::Count).await.unwrap();
        client.status(&task.id).await.unwrap()
    }
}

/// A daemon that answers every request with `reply` (a whole line), or never answers when
/// there is none.
pub fn answering(socket: &Path, reply: Option<&'static str>) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        let mut unanswered = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            match reply {
                Some(reply) => write.write_all(reply.as_bytes()).await.unwrap(),
                None => unanswered.push(write),
            }
        }
    });
}

/// The dashboard on a free loopback port, and a browser that has not logged in.
pub struct Web {
    pub app: Arc<App>,
    pub code: String,
    pub http: reqwest::Client,
    pub url: String,
    server: JoinHandle<()>,
}

impl Drop for Web {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Web {
    pub async fn start(socket: PathBuf) -> Self {
        Self::start_within(socket, Duration::from_secs(60)).await
    }

    /// With a daemon that has `answer_within` to answer.
    pub async fn start_within(socket: PathBuf, answer_within: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (app, code) = App::new(Client::new(socket), port, answer_within).unwrap();
        let service = router(app.clone());
        let server = tokio::spawn(serve::serve(listener, service, std::future::pending()));
        Self {
            url: app.secrets.origin.clone(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            app,
            code,
            server,
        }
    }

    pub fn login_request(&self, code: &str) -> RequestBuilder {
        self.http
            .post(format!("{}/login", self.url))
            .header(header::ORIGIN, &self.url)
            .body(code.to_owned())
    }

    pub async fn log_in(&self) {
        let response = self.login_request(&self.code).send().await.unwrap();
        assert_eq!(response.status(), 200);
    }

    pub fn cookie(&self) -> String {
        format!("{}={}", self.app.secrets.cookie, self.app.secrets.session)
    }

    /// A GET behind the login, with the session cookie.
    pub fn get(&self, path: &str) -> RequestBuilder {
        self.http
            .get(format!("{}{}{path}", self.url, self.app.secrets.base))
            .header(header::COOKIE, self.cookie())
    }

    pub async fn page(&self, path: &str) -> String {
        let response = self.get(path).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        response.text().await.unwrap()
    }

    /// The one-time id of a fresh chat form.
    pub async fn form(&self) -> String {
        let page = self.page("/chat").await;
        let start = page.find(r#"id="form-id" value=""#).unwrap() + 20;
        page[start..start + 64].to_owned()
    }

    pub fn post_form(&self, fields: &[(&str, &str)]) -> RequestBuilder {
        self.http
            .post(format!("{}{}/send", self.url, self.app.secrets.base))
            .header(header::COOKIE, self.cookie())
            .header(header::ORIGIN, &self.url)
            .form(fields)
    }

    pub async fn send(&self, form: &str, agent: &str, prompt: &str) -> Response {
        let csrf = self.app.secrets.csrf.clone();
        self.post_form(&[
            ("csrf", &csrf),
            ("form", form),
            ("agent", agent),
            ("prompt", prompt),
        ])
        .send()
        .await
        .unwrap()
    }
}
