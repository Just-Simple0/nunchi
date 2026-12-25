//! Ported from oheasy `rust/src/muse/gateway.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use std::time::Duration;

use prost::Message;
use tokio::time::timeout;

use super::super::wire::{self, ApplicationRequest, FrameKind, Header, Reassembler, ServiceType};
use super::{Connection, Gateway, MuseError, receive, send};

const MAX_BODY: usize = 32 * 1024 * 1024;
type RpcResponse = (i32, Vec<(String, String)>, Vec<u8>);

impl Gateway {
    pub fn is_open(&self) -> bool {
        self.connection.is_some()
    }

    /// One outstanding RPC. Cancellation or failure drops both socket and nonce state.
    pub async fn request(
        &mut self,
        service: ServiceType,
        verb: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: Duration,
    ) -> Result<RpcResponse, MuseError> {
        if (verb.eq_ignore_ascii_case("GET") && !body.is_empty())
            || body.len() > MAX_BODY
            || !path.starts_with('/')
            || path.contains(['\r', '\n'])
        {
            return Err(MuseError::new("bad_input", "invalid RPC path or body"));
        }
        let mut connection = self
            .connection
            .take()
            .ok_or_else(|| MuseError::new("closed", "gateway requires reconnection"))?;
        let request = ApplicationRequest {
            verb: verb.to_ascii_uppercase(),
            path: path.into(),
            headers: request_headers(headers, !body.is_empty()),
            body: body.to_vec(),
            end_body: true,
        };
        let response = timeout(
            limit,
            connection.exchange(service, request, &mut self.written),
        )
        .await
        .map_err(|_| MuseError::new("timeout", "gateway RPC timed out"))??;
        self.connection = Some(connection);
        Ok(response)
    }
}

fn request_headers(input: &[(&str, &str)], has_body: bool) -> Vec<Header> {
    let mut headers: Vec<_> = input
        .iter()
        .map(|&(key, value)| Header {
            key: key.to_ascii_lowercase(),
            value: value.into(),
        })
        .collect();
    if !headers.iter().any(|h| h.key == "x-request-id") {
        headers.push(Header {
            key: "x-request-id".into(),
            value: uuid::Uuid::now_v7().to_string(),
        });
    }
    if has_body && !headers.iter().any(|h| h.key == "content-type") {
        headers.push(Header {
            key: "content-type".into(),
            value: "application/json".into(),
        });
    }
    headers
}

impl Connection {
    async fn exchange(
        &mut self,
        service: ServiceType,
        request: ApplicationRequest,
        written: &mut bool,
    ) -> Result<RpcResponse, MuseError> {
        let id = self.next_stream;
        let max_response = match request.path.split('?').next() {
            Some("/chat/history" | "/approvals") => 4 * 1024 * 1024,
            _ => MAX_BODY,
        };
        self.next_stream = id
            .checked_add(1)
            .ok_or_else(|| MuseError::new("closed", "stream ids exhausted"))?;
        let payload = wire::encode_request(service, id, request);
        let mut frames = wire::split(&payload)?.peekable();
        while let Some(frame) = frames.next() {
            let encrypted = self.noise.encrypt(&frame.encode_to_vec())?;
            // A write that fails or is cancelled can still have delivered its bytes.
            *written |= frames.peek().is_none();
            send(&mut self.ws, encrypted).await?;
        }
        let mut groups = Reassembler::default();
        let mut response = None;
        loop {
            let cipher = receive(&mut self.ws).await?;
            let plain = self.noise.decrypt(&cipher)?;
            let frame = wire::NoiseTransportFrame::decode(plain.as_slice())
                .map_err(|_| MuseError::new("protocol", "invalid transport frame"))?;
            let Some(bytes) = groups.push(frame) else {
                continue;
            };
            let frame = wire::decode_response(&bytes)
                .map_err(|_| MuseError::new("protocol", "invalid service frame"))?;
            if frame.stream_id != id {
                continue; // Includes the stream 0 reset after the kick.
            }
            match frame.kind {
                Some(FrameKind::Response(head)) if response.is_none() => {
                    if head.body.len() > max_response {
                        return Err(MuseError::new("protocol", "RPC body exceeds route limit"));
                    }
                    response = Some(head);
                }
                Some(FrameKind::BodyChunk(chunk)) => {
                    let Some(head) = response.as_mut() else {
                        return Err(MuseError::new("protocol", "unexpected RPC frame"));
                    };
                    if head.body.len().saturating_add(chunk.data.len()) > max_response {
                        return Err(MuseError::new("protocol", "RPC body exceeds route limit"));
                    }
                    head.body.extend_from_slice(&chunk.data);
                    head.end_body = chunk.end_body;
                }
                Some(FrameKind::Reset(reset)) => {
                    return Err(MuseError::new(
                        "reset",
                        &format!("stream reset ({})", reset.code),
                    ));
                }
                Some(FrameKind::Response(_) | FrameKind::Request(_)) | None => {
                    return Err(MuseError::new("protocol", "unexpected RPC frame"));
                }
            }
            if let Some(done) = response.take_if(|r| r.end_body) {
                let headers = done
                    .headers
                    .into_iter()
                    .map(|h| (h.key.to_ascii_lowercase(), h.value))
                    .collect();
                return Ok((done.status, headers, done.body));
            }
        }
    }
}
