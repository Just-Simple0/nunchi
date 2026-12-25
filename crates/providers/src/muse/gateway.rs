//! Ported from oheasy `rust/src/muse/gateway.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

mod rpc;
#[cfg(test)]
mod tests;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_rustls::rustls;
use tokio_tungstenite::tungstenite::{
    Error, Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, client_async_tls_with_config};
use tracing::instrument::WithSubscriber;

use super::noise::{Initiator, MAX_MSG, Msg1Payload, ServerKey, Transport};
use super::{MuseError, encode_segment};

pub const DEFAULT_GW: &str = "wss://hatch.metaaivm.com";
const WINDOW: Duration = Duration::from_secs(20);
const MAX_WS_MSG: usize = MAX_MSG + 1024;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Endpoint<'a> {
    pub base: &'a str,
    pub vm_id: &'a str,
    pub hatch_token: &'a str,
    pub user_agent: &'a str,
}

impl Endpoint<'_> {
    fn url(&self) -> Result<Url, MuseError> {
        let invalid = || MuseError::new("bad_input", "invalid gateway endpoint");
        let mut url = Url::parse(self.base).map_err(|_| invalid())?;
        match (url.scheme(), url.host_str()) {
            ("wss", Some(_)) | ("ws", Some("127.0.0.1" | "[::1]" | "localhost")) => {}
            _ => return Err(invalid()),
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || self.vm_id.is_empty()
            || !self
                .vm_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err(invalid());
        }
        if self.hatch_token.is_empty() {
            return Err(MuseError::new("login_required", "missing hatch token"));
        }
        url.set_path(&format!("{}/v1/noise", url.path().trim_end_matches('/')));
        url.set_query(Some(&format!(
            "vm_id={}&auth_token={}&app_id=hatch-web",
            self.vm_id,
            encode_segment(self.hatch_token)
        )));
        Ok(url)
    }

    async fn upgrade(&self, url: &Url) -> Result<Socket, MuseError> {
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| MuseError::new("bad_input", "invalid upgrade request"))?;
        let headers = request.headers_mut();
        headers.insert("Origin", HeaderValue::from_static("https://muse.ai"));
        headers.insert(
            "User-Agent",
            HeaderValue::from_str(self.user_agent)
                .map_err(|_| MuseError::new("bad_input", "invalid user agent"))?,
        );
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MSG))
            .max_frame_size(Some(MAX_WS_MSG));
        let host = url
            .host_str()
            .ok_or_else(|| MuseError::new("bad_input", "missing host"))?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| MuseError::new("bad_input", "missing port"))?;
        let socket = TcpStream::connect((host.trim_matches(['[', ']']), port))
            .await
            .map_err(|_| MuseError::new("network", "gateway connection failed"))?;
        if url.scheme() == "ws" && !socket.peer_addr().is_ok_and(|peer| peer.ip().is_loopback()) {
            return Err(MuseError::new(
                "bad_input",
                "plaintext requires a loopback peer",
            ));
        }
        // Even dependency-level trace output during upgrade may contain the query.
        client_async_tls_with_config(request, socket, Some(config), None)
            .with_subscriber(tracing::subscriber::NoSubscriber::default())
            .await
            .map(|(ws, _)| ws)
            .map_err(upgrade_error)
    }
}

fn upgrade_error(error: Error) -> MuseError {
    match error {
        Error::Http(response) => {
            let code = response.status().as_u16();
            if let Some(error) =
                super::refusal::upgrade(code, response.body().as_deref().unwrap_or_default())
            {
                return error;
            }
            let kind = match code {
                401 => "unauthorized",
                403 => "forbidden",
                502..=504 => "gateway_unavailable",
                _ => "refused",
            };
            MuseError::new(kind, &format!("gateway refused upgrade (HTTP {code})"))
        }
        Error::Io(io) => match io.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
            Some(rustls::Error::InvalidCertificate(_)) => {
                MuseError::new("tls_cert", "untrusted gateway certificate")
            }
            Some(_) => MuseError::new("tls", "gateway TLS failed"),
            None => MuseError::new("network", "gateway connection failed"),
        },
        _ => MuseError::new("network", "gateway upgrade failed"),
    }
}

pub struct Gateway {
    connection: Option<Connection>,
    /// Whether a whole request frame was handed to the socket since this was last cleared, so
    /// the other side may have acted on it.
    pub written: bool,
}

pub enum Recovery {
    Wake,
    Reconnect,
}

struct Connection {
    ws: Socket,
    noise: Transport,
    next_stream: i64,
}

impl Gateway {
    pub async fn open<F>(
        endpoint: Endpoint<'_>,
        pin: Option<ServerKey>,
        mut recover: impl FnMut(Recovery) -> F,
    ) -> Result<(Self, ServerKey), MuseError>
    where
        F: Future<Output = Result<(), MuseError>>,
    {
        let url = endpoint.url()?;
        let mut woke = false;
        let mut mode = Msg1Payload::Empty;
        let mut retrying = false;
        let result = timeout(WINDOW, async {
            loop {
                let mut ws = match endpoint.upgrade(&url).await {
                    Ok(ws) => ws,
                    Err(e) if e.kind == "gateway_unavailable" => {
                        retrying = true;
                        if !woke {
                            recover(Recovery::Wake).await?;
                            woke = true;
                        }
                        sleep(Duration::from_secs(2)).await;
                        recover(Recovery::Reconnect).await?;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                retrying = false;
                let fallback = matches!(mode, Msg1Payload::Empty);
                let (initiator, first) = Initiator::start(mode)?;
                send(&mut ws, first).await?;
                let second = match receive(&mut ws).await {
                    Err(e) if e.kind == "closed" && fallback => {
                        mode = Msg1Payload::Nonce;
                        recover(Recovery::Reconnect).await?;
                        continue;
                    }
                    Err(e) if e.kind == "closed" => {
                        return Err(MuseError::new(
                            "handshake_closed",
                            "gateway closed before msg2",
                        ));
                    }
                    other => other?,
                };
                let (mut noise, key, third) = initiator.finish(&second, pin)?;
                send(&mut ws, third).await?;
                send(&mut ws, noise.encrypt(&[])?).await?;
                return Ok((
                    Self {
                        connection: Some(Connection {
                            ws,
                            noise,
                            next_stream: 1,
                        }),
                        written: false,
                    },
                    key,
                ));
            }
        })
        .await;
        result.map_err(|_| {
            let kind = if retrying {
                "gateway_unavailable"
            } else {
                "timeout"
            };
            MuseError::new(kind, "gateway connection timed out")
        })?
    }
}

async fn send(ws: &mut Socket, data: Vec<u8>) -> Result<(), MuseError> {
    ws.send(Message::Binary(data.into()))
        .await
        .map_err(|_| MuseError::new("closed", "gateway write failed"))
}

async fn receive(ws: &mut Socket) -> Result<prost::bytes::Bytes, MuseError> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Binary(data))) => return Ok(data),
            Some(Ok(Message::Close(_)))
            | None
            | Some(Err(Error::Io(_) | Error::ConnectionClosed))
            | Some(Err(Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            ))) => return Err(MuseError::new("closed", "gateway closed connection")),
            Some(Err(_)) => return Err(MuseError::new("protocol", "invalid gateway message")),
            Some(Ok(_)) => continue,
        }
    }
}
