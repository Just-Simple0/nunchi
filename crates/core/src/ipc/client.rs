use super::*;
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    pub async fn agents(&self) -> Result<Vec<AgentInfo>> {
        match self.call(&Request::Agents {}).await? {
            Reply::Agents(agents) => Ok(agents),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn ask(&self, agent: &str, prompt: &str) -> Result<Task> {
        self.task_reply(&Request::Ask {
            agent: agent.to_owned(),
            prompt: prompt.to_owned(),
        })
        .await
    }

    pub async fn status(&self, task_id: &str) -> Result<Task> {
        self.task_reply(&Request::Status {
            task_id: task_id.to_owned(),
        })
        .await
    }

    pub async fn wait(&self, task_id: &str, timeout: Duration) -> Result<Task> {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self.task_reply(&Request::Wait {
            task_id: task_id.to_owned(),
            timeout_ms,
        })
        .await
    }

    pub async fn inbox(&self, agent: &str, action: Action) -> Result<Outcome> {
        let request = Request::Inbox {
            agent: agent.to_owned(),
            action,
        };
        match self.call(&request).await? {
            Reply::Inbox(result) => Ok(result),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn history(&self, query: HistoryQuery) -> Result<Vec<Event>> {
        match self.call(&Request::History(query)).await? {
            Reply::History(events) => Ok(events),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn approvals(&self, all: bool) -> Result<Vec<Approval>> {
        match self.call(&Request::Approvals { all }).await? {
            Reply::Approvals(approvals) => Ok(approvals),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn routes(&self) -> Result<Vec<Route>> {
        match self.call(&Request::Routes {}).await? {
            Reply::Routes(routes) => Ok(routes),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn disable_route(&self, agent: &str, reason: &str) -> Result<Route> {
        let request = Request::DisableRoute {
            agent: agent.to_owned(),
            reason: reason.to_owned(),
        };
        match self.call(&request).await? {
            Reply::Route(route) => Ok(route),
            other => Err(unexpected(&other)),
        }
    }

    async fn task_reply(&self, request: &Request) -> Result<Task> {
        match self.call(request).await? {
            Reply::Task(task) => Ok(task),
            other => Err(unexpected(&other)),
        }
    }

    async fn call(&self, request: &Request) -> Result<Reply> {
        let bytes = encode_line(request)?;
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(Error::Protocol(format!(
                "request exceeds {MAX_REQUEST_BYTES} bytes"
            )));
        }
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    Error::DaemonUnavailable(self.socket.display().to_string())
                }
                _ => err.into(),
            })?;
        let (read, mut write) = stream.into_split();
        write.write_all(&bytes).await?;

        let mut line = String::new();
        BufReader::new(read.take(const { MAX_REPLY_BYTES as u64 }))
            .read_line(&mut line)
            .await?;
        let envelope: Envelope<&RawValue> = serde_json::from_str(&line).map_err(protocol_error)?;
        if envelope.v != PROTOCOL_VERSION {
            return Err(Error::Protocol(format!(
                "daemon speaks protocol {}, this client speaks {PROTOCOL_VERSION}",
                envelope.v
            )));
        }
        match serde_json::from_str(envelope.body.get()).map_err(protocol_error)? {
            Reply::Error(message) => Err(Error::Remote(message)),
            reply => Ok(reply),
        }
    }
}

fn unexpected(reply: &Reply) -> Error {
    Error::Protocol(format!("unexpected reply: {reply:?}"))
}
