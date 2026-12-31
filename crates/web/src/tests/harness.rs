use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::inbox::{Action, Policy};
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    ApprovalKind, AskOptions, Capabilities, Delivery, Task, TaskQuery, TaskSummary, Transport,
};
use nunchi_core::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent,
};
use nunchi_core::room::{NewRoom, Room, RoomChange};
use reqwest::{RequestBuilder, Response, header};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::{ANSWER_WITHIN, App, router, serve};

/// Breaks out of text and of quoted attributes, and would make htmx fetch something.
pub const HOSTILE: &str = r#"<script>alert(1)</script>"'><img src=x onerror=alert(2)><div hx-get="/evil" hx-trigger="load">"#;

struct Fake {
    id: &'static str,
    transport: Transport,
    inbox: bool,
    sent: mpsc::UnboundedSender<String>,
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
            transport: self.transport,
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

    async fn send(&self, task: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        // Nobody listens once the test is over.
        let _ = self.sent.send(task.id);
        Ok(())
    }
}

pub struct Daemon {
    home: tempfile::TempDir,
    stop: Option<oneshot::Sender<()>>,
    run: Option<JoinHandle<()>>,
    /// The tasks that reached an agent other than `mailbox`.
    pub sent: mpsc::UnboundedReceiver<String>,
}

impl Daemon {
    pub async fn start() -> Self {
        let mut daemon = Self {
            home: tempfile::tempdir().unwrap(),
            stop: None,
            run: None,
            sent: mpsc::unbounded_channel().1,
        };
        daemon.restart().await;
        daemon
    }

    pub async fn restart(&mut self) {
        let ledger = Ledger::open(&self.home.path().join("ledger.db")).unwrap();
        let (sender, sent) = mpsc::unbounded_channel();
        self.sent = sent;
        let agent = |id, inbox, transport| -> Arc<dyn Provider> {
            let sent = sender.clone();
            Arc::new(Fake {
                id,
                inbox,
                sent,
                transport,
            })
        };
        let providers = vec![
            agent("helper", false, Transport::Private),
            agent("mailbox", true, Transport::Private),
            agent(HOSTILE, false, Transport::Local),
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

    pub async fn room(&self, id: &str, name: &str, agents: &[&str]) -> Room {
        let new = NewRoom {
            id: id.into(),
            name: name.into(),
            agents: agents.iter().map(|&agent| agent.into()).collect(),
        };
        self.client().create_room(new).await.unwrap()
    }

    pub async fn archive(&self, room_id: &str) {
        let change = RoomChange {
            room_id: room_id.into(),
            archived: Some(true),
            ..Default::default()
        };
        self.client().change_room(change).await.unwrap();
    }

    pub async fn ask_in(&self, room_id: &str, agent: &str, prompt: &str) -> Task {
        let options = AskOptions {
            room_id: Some(room_id),
            ..Default::default()
        };
        let sent = self.client().ask_with(agent, prompt, options).await;
        sent.unwrap().task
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

/// A daemon that answers every request with `reply` (a whole line).
pub fn answering(socket: &Path, reply: &'static str) {
    unanswering(socket, move |_| Some(reply));
}

/// A daemon that answers a request line with what `reply` makes of it. A request it makes
/// nothing of is never answered, only reported.
pub fn unanswering(
    socket: &Path,
    reply: impl Fn(&str) -> Option<&'static str> + Send + 'static,
) -> mpsc::UnboundedReceiver<()> {
    responding(socket, reply)
}

pub fn responding<T: AsRef<str> + Send + 'static>(
    socket: &Path,
    reply: impl Fn(&str) -> Option<T> + Send + 'static,
) -> mpsc::UnboundedReceiver<()> {
    let listener = UnixListener::bind(socket).unwrap();
    let (asks, asked) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut unanswered = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            match reply(&line) {
                Some(reply) => write.write_all(reply.as_ref().as_bytes()).await.unwrap(),
                None => {
                    unanswered.push(write);
                    asks.send(()).unwrap();
                }
            }
        }
    });
    asked
}

/// The answer to `request` once the daemon, which reports to `asked` that it was asked, has
/// let all of `ANSWER_WITHIN` pass.
pub async fn outlast<T>(
    asked: &mut mpsc::UnboundedReceiver<()>,
    request: impl Future<Output = T>,
) -> T {
    let (answer, ()) = tokio::join!(request, async {
        asked.recv().await.unwrap();
        leap(ANSWER_WITHIN);
    });
    answer
}

/// Moves the clock ahead by `by` at once and lets it run on.
pub fn leap(by: Duration) {
    tokio::time::pause();
    jump(by);
    tokio::time::resume();
}

/// Moves a clock that stands still ahead by `by` at once.
pub fn jump(by: Duration) {
    // The first poll moves the clock; the rest would only yield.
    let _ = pin!(tokio::time::advance(by)).poll(&mut Context::from_waker(Waker::noop()));
}

/// Keeps the clock still until dropped, while sockets go on working. After a minute it moves
/// again, so that a test nobody answers fails instead of hanging.
pub struct Frozen(#[expect(dead_code)] std::sync::mpsc::Sender<()>);

pub fn freeze() -> Frozen {
    tokio::time::pause();
    // Tokio moves a paused clock on by itself only while no blocking task runs.
    let (held, dropped) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || dropped.recv_timeout(Duration::from_secs(60)));
    Frozen(held)
}

impl Drop for Frozen {
    fn drop(&mut self) {
        tokio::time::resume();
    }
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
        Self::with_language(socket, None, Some("ko")).await
    }

    pub async fn with_language(
        socket: PathBuf,
        lang: Option<crate::Lang>,
        accept: Option<&str>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (app, code) = App::new(Client::new(socket), port, lang).unwrap();
        let mut headers = header::HeaderMap::new();
        if let Some(value) = accept {
            headers.insert(header::ACCEPT_LANGUAGE, value.parse().unwrap());
        }
        let service = router(app.clone());
        let server = tokio::spawn(serve::serve(listener, service, std::future::pending()));
        Self {
            url: app.secrets.origin.clone(),
            http: reqwest::Client::builder()
                .no_proxy()
                .default_headers(headers)
                .build()
                .unwrap(),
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

    /// The clock stands still meanwhile, so a slow machine never meets `ANSWER_WITHIN`.
    pub async fn page(&self, path: &str) -> String {
        let _still = freeze();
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
        self.post("/send", fields)
    }

    /// A form post behind the login, as this dashboard's own pages make it.
    pub fn post(&self, path: &str, fields: &[(&str, &str)]) -> RequestBuilder {
        self.http
            .post(format!("{}{}{path}", self.url, self.app.secrets.base))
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
