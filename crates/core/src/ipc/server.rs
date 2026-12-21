use super::*;
pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    socket: std::fs::Metadata,
    _lock: File,
}

fn remove_same_socket(path: &Path, original: &std::fs::Metadata) -> std::io::Result<()> {
    let current = std::fs::symlink_metadata(path)?;
    if current.file_type().is_socket()
        && current.dev() == original.dev()
        && current.ino() == original.ino()
    {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

impl Server {
    pub async fn bind(path: &Path) -> Result<Self> {
        let lock = daemon_lock(path)?
            .ok_or_else(|| Error::Config("a daemon is already running".into()))?;
        if let Ok(existing) = std::fs::symlink_metadata(path) {
            if !existing.file_type().is_socket() {
                return Err(Error::Config(format!("not a socket: {}", path.display())));
            }
            match UnixStream::connect(path).await {
                Ok(_) => {
                    return Err(Error::Config(format!(
                        "a daemon is already listening on {}",
                        path.display()
                    )));
                }
                Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    remove_same_socket(path, &existing)?;
                }
                Err(err) => return Err(err.into()),
            }
        }
        let listener = UnixListener::bind(path)?;
        let socket = std::fs::symlink_metadata(path)?;
        std::fs::set_permissions(path, Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path: path.to_owned(),
            socket,
            _lock: lock,
        })
    }

    pub async fn run(self, hub: Arc<Hub>, shutdown: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(shutdown);
        let mut handlers = JoinSet::new();
        let sweep = hub.sweep_inboxes();
        tokio::pin!(sweep);
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                () = &mut sweep => break,
                finished = handlers.join_next(), if !handlers.is_empty() => {
                    if let Some(Err(err)) = finished {
                        tracing::warn!(%err, "ipc handler failed");
                    }
                }
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let hub = hub.clone();
                        handlers.spawn(async move {
                            if let Err(err) = handle(&hub, stream).await {
                                tracing::warn!(%err, "ipc connection failed");
                            }
                        });
                    }
                    Err(err) => tracing::warn!(%err, "could not accept ipc connection"),
                },
            }
        }
        drop(self.listener);
        hub.close().await;
        handlers.shutdown().await;
        let reconciled = hub.fail_interrupted_tasks().await;
        match remove_same_socket(&self.path, &self.socket) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
        drop(self._lock);
        reconciled
    }
}

async fn handle(hub: &Hub, stream: UnixStream) -> Result<()> {
    let (mut read, mut write) = stream.into_split();
    let mut line = Vec::new();
    if BufReader::new((&mut read).take(const { MAX_REQUEST_BYTES as u64 }))
        .read_until(b'\n', &mut line)
        .await?
        == 0
    {
        return Ok(());
    }
    let reply = if !line.ends_with(b"\n") {
        Reply::Error(if line.len() == MAX_REQUEST_BYTES {
            format!("request exceeds {MAX_REQUEST_BYTES} bytes")
        } else {
            "request must end with a newline".into()
        })
    } else {
        match serde_json::from_slice::<Envelope<&RawValue>>(&line) {
            Ok(envelope) if envelope.v != PROTOCOL_VERSION => Reply::Error(format!(
                "unsupported protocol version {} (daemon speaks {PROTOCOL_VERSION})",
                envelope.v
            )),
            Ok(envelope) => match serde_json::from_str(envelope.body.get()) {
                Ok(request) => dispatch(hub, request).await,
                Err(err) => Reply::Error(format!("malformed request: {err}")),
            },
            Err(err) => Reply::Error(format!("malformed request: {err}")),
        }
    };
    let mut bytes = encode_line(&reply)?;
    if bytes.len() > MAX_REPLY_BYTES {
        let message = match reply {
            Reply::History(_) => Error::HistoryTooLarge.to_string(),
            Reply::Task(_)
            | Reply::Inbox(_)
            | Reply::Agents(_)
            | Reply::Approvals(_)
            | Reply::Routes(_)
            | Reply::Route(_)
            | Reply::Error(_) => {
                format!("reply exceeds {MAX_REPLY_BYTES} bytes")
            }
        };
        bytes = encode_line(&Reply::Error(message))?;
    }
    write.write_all(&bytes).await?;
    write.shutdown().await?;
    if !line.ends_with(b"\n") && line.len() == MAX_REQUEST_BYTES {
        // Let a peer finish writing its frame without a broken pipe masking the error.
        let mut discard = [0; 8192];
        loop {
            let n = read.read(&mut discard).await?;
            if n == 0 || discard[..n].contains(&b'\n') {
                break;
            }
        }
    }
    Ok(())
}
