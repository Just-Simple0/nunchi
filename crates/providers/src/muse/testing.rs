//! Ported from oheasy `rust/src/muse/gateway.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request},
    http::StatusCode,
};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

use super::noise::{MAX_MSG, PATTERN, ServerKey};
use super::wire::{
    ApplicationRequest, FrameKind, NoiseTransportFrame, Reassembler, Reset, ServiceFrame,
    ServiceRequest, ServiceResponse, ServiceType, split,
};

type Socket = WebSocketStream<TcpStream>;

pub struct FakeGateway {
    pub upgrades: std::sync::Mutex<Vec<String>>,
    pub base: String,
    pub public: ServerKey,
    listener: TcpListener,
    keys: snow::Keypair,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The client went away before the handshake finished (e.g. its max_wait fired).
    Hangup,
    BeforeMsg3,
    Connected,
}

impl FakeGateway {
    pub fn rotate(&mut self) {
        self.keys = snow::Builder::new(PATTERN.parse().unwrap())
            .generate_keypair()
            .unwrap();
        self.public = self.keys.public.as_slice().try_into().unwrap();
    }

    pub async fn unauthorized(&self) {
        self.refuse(StatusCode::UNAUTHORIZED).await;
    }

    pub async fn refuse(&self, status: StatusCode) {
        let (tcp, _) = self.listener.accept().await.unwrap();
        let refusal = accept_hdr_async(tcp, |_: &Request, _| {
            let mut error = ErrorResponse::new(None);
            *error.status_mut() = status;
            Err(error)
        });
        assert!(refusal.await.is_err());
    }

    pub async fn bind() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let keys = snow::Builder::new(PATTERN.parse().unwrap())
            .generate_keypair()
            .unwrap();
        Self {
            upgrades: Default::default(),
            base: format!("ws://{}", listener.local_addr().unwrap()),
            public: keys.public.as_slice().try_into().unwrap(),
            listener,
            keys,
        }
    }

    /// Drive one connection under the caller's timeout, reusing the same key on later calls.
    pub async fn serve(
        &self,
        fail_first: usize,
        mut handler: impl FnMut(ServiceType, ApplicationRequest) -> Vec<FrameKind>,
    ) -> Outcome {
        for _ in 0..fail_first {
            self.refuse(StatusCode::BAD_GATEWAY).await;
        }
        let (tcp, _) = self.listener.accept().await.unwrap();
        let Ok(mut ws) = accept_hdr_async(tcp, |req: &Request, response| {
            assert_eq!(req.uri().path(), "/v1/noise");
            self.upgrades
                .lock()
                .unwrap()
                .push(req.uri().query().unwrap().into());
            assert_eq!(req.headers()["origin"], "https://muse.ai");
            assert!(req.headers().contains_key("user-agent"));
            Ok(response)
        })
        .await
        else {
            return Outcome::Hangup;
        };
        let mut responder = snow::Builder::new(PATTERN.parse().unwrap())
            .local_private_key(&self.keys.private)
            .unwrap()
            .build_responder()
            .unwrap();
        let mut buf = vec![0; MAX_MSG];
        let Some(first) = binary(&mut ws).await else {
            return Outcome::Hangup;
        };
        assert_eq!(responder.read_message(&first, &mut buf).unwrap(), 0);
        let n = responder.write_message(b"att", &mut buf).unwrap();
        if ws.send(Message::binary(buf[..n].to_vec())).await.is_err() {
            return Outcome::Hangup;
        }
        let Some(third) = binary(&mut ws).await else {
            return Outcome::BeforeMsg3;
        };
        responder.read_message(&third, &mut buf).unwrap();
        let mut peer = Peer {
            ws,
            noise: responder.into_transport_mode().unwrap(),
        };
        let Some(kick) = binary(&mut peer.ws).await else {
            return Outcome::Hangup;
        };
        assert_eq!(peer.noise.read_message(&kick, &mut buf).unwrap(), 0);
        let mut groups = Reassembler::default();
        while let Some(cipher) = binary(&mut peer.ws).await {
            let n = peer.noise.read_message(&cipher, &mut buf).unwrap();
            let chunk = NoiseTransportFrame::decode(&buf[..n]).unwrap();
            let Some(bytes) = groups.push(chunk) else {
                continue;
            };
            let outer = ServiceRequest::decode(bytes.as_slice()).unwrap();
            let frame = ServiceFrame::decode(outer.payload.as_slice()).unwrap();
            let Some(FrameKind::Request(request)) = frame.kind else {
                panic!("expected RPC request");
            };
            // A client that gave up (e.g. max_wait) may hang up mid-reply; end the session.
            if !peer.send(0, FrameKind::Reset(Reset::default())).await {
                break;
            }
            for kind in handler(outer.service(), request) {
                if !peer.send(frame.stream_id, kind).await {
                    return Outcome::Connected;
                }
            }
        }
        Outcome::Connected
    }
}

async fn binary(ws: &mut Socket) -> Option<prost::bytes::Bytes> {
    match ws.next().await {
        Some(Ok(Message::Binary(bytes))) => Some(bytes),
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => None,
        Some(Ok(_)) => panic!("expected binary frame"),
    }
}

struct Peer {
    ws: Socket,
    noise: snow::TransportState,
}

impl Peer {
    /// Returns false once the client has closed the connection.
    async fn send(&mut self, stream_id: i64, kind: FrameKind) -> bool {
        let frame = ServiceFrame {
            stream_id,
            kind: Some(kind),
        };
        let bytes = ServiceResponse {
            payload: frame.encode_to_vec(),
        }
        .encode_to_vec();
        let mut buf = vec![0; MAX_MSG];
        for chunk in split(&bytes).unwrap().rev() {
            let n = self
                .noise
                .write_message(&chunk.encode_to_vec(), &mut buf)
                .unwrap();
            if self
                .ws
                .send(Message::binary(buf[..n].to_vec()))
                .await
                .is_err()
            {
                return false;
            }
        }
        true
    }
}
