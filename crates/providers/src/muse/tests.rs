//! Ported from oheasy `rust/src/muse/{noise,wire,gateway}.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use std::time::Duration;

use prost::Message as _;
use tokio::time::timeout;

use super::gateway::{Endpoint, Gateway};
use super::noise::{Initiator, MAX_MSG, Msg1Payload};
use super::routes::{APPROVALS, CHAT_STREAM};
use super::testing::{FakeGateway, Outcome};
use super::wire::{
    ApplicationResponse, BodyChunk, FrameKind, Header, NoiseTransportFrame, Reassembler,
    ServiceType, split,
};

/// Only ends a test that hangs. Some tests move the clock ahead by most of a minute.
pub(super) const LIMIT: Duration = Duration::from_secs(120);

pub(super) fn endpoint(base: &str) -> Endpoint<'_> {
    Endpoint {
        base,
        vm_id: "test-vm",
        hatch_token: "test-marker+/=",
        user_agent: "nunchi-test",
    }
}

pub(super) async fn paired<A: Future, B: Future>(client: A, server: B) -> (A::Output, B::Output) {
    timeout(LIMIT, async { tokio::join!(client, server) })
        .await
        .expect("loopback exchange timed out")
}

#[test]
fn xx_round_trip_uses_fresh_client_keys() {
    let builder = snow::Builder::new("Noise_XX_25519_AESGCM_SHA256".parse().unwrap());
    let key = builder.generate_keypair().unwrap();
    let mut clients = Vec::new();
    for mode in [Msg1Payload::Empty, Msg1Payload::Nonce] {
        let mut peer = snow::Builder::new("Noise_XX_25519_AESGCM_SHA256".parse().unwrap())
            .local_private_key(&key.private)
            .unwrap()
            .build_responder()
            .unwrap();
        let mut buf = vec![0; MAX_MSG];
        let (client, first) = Initiator::start(mode).unwrap();
        let n = peer.read_message(&first, &mut buf).unwrap();
        match mode {
            Msg1Payload::Empty => assert_eq!(n, 0),
            Msg1Payload::Nonce => assert_eq!((n, &buf[..2]), (34, &[10, 32][..])),
        }
        let n = peer.write_message(b"attestation", &mut buf).unwrap();
        let (mut client, seen, third) = client.finish(&buf[..n], None).unwrap();
        assert_eq!(seen.as_slice(), key.public);
        assert_eq!(peer.read_message(&third, &mut buf).unwrap(), 0);
        clients.push(peer.get_remote_static().unwrap().to_vec());
        let mut peer = peer.into_transport_mode().unwrap();
        let n = peer
            .read_message(&client.encrypt(b"hello").unwrap(), &mut buf)
            .unwrap();
        assert_eq!(&buf[..n], b"hello");
        let n = peer.write_message(b"reply", &mut buf).unwrap();
        assert_eq!(client.decrypt(&buf[..n]).unwrap(), b"reply");
        let n = peer.write_message(b"bad", &mut buf).unwrap();
        buf[0] ^= 1;
        assert_eq!(client.decrypt(&buf[..n]).unwrap_err().kind, "decrypt");
    }
    assert_ne!(clients[0], clients[1]);
}

#[test]
fn reversed_interleaved_chunks_preserve_bytes() {
    let a = [vec![1; 49152], vec![2; 49152], vec![3; 5]].concat();
    let b = [vec![4; 49152], vec![5; 49152], vec![6; 1]].concat();
    let mut groups = Reassembler::default();
    let mut output = Vec::new();
    for (left, right) in split(&a).unwrap().rev().zip(split(&b).unwrap()) {
        for frame in [left, right] {
            let encoded = frame.encode_to_vec();
            let decoded = NoiseTransportFrame::decode(encoded.as_slice()).unwrap();
            assert_eq!(decoded.total_chunks, Some(3));
            assert!(decoded.payload().len() <= 49152);
            output.extend(groups.push(decoded));
        }
    }
    assert_eq!(output, [a, b]);
    let empty = split(&[]).unwrap().next().unwrap();
    assert_eq!(groups.push(empty), Some(Vec::new()));
}

fn part(id: i64, index: u32, total: u32) -> NoiseTransportFrame {
    NoiseTransportFrame {
        chunk_id: Some(id),
        chunk_index: Some(index),
        total_chunks: Some(total),
        payload: Some(vec![42]),
    }
}

#[test]
fn excess_groups_evict_oldest_and_invalid_totals_are_ignored() {
    let mut groups = Reassembler::default();
    for id in 0..129 {
        assert_eq!(groups.push(part(id, 0, 2)), None);
    }
    assert_eq!(groups.push(part(128, 1, 2)), Some(vec![42, 42]));
    assert_eq!(groups.push(part(0, 1, 2)), None);
    assert_eq!(groups.push(part(1, 0, 4097)), None);
    assert_eq!(groups.push(part(1, 1, 2)), Some(vec![42, 42]));
    assert_eq!(groups.push(part(2, 0, 4096)), None);
    assert_eq!(groups.push(part(2, 1, 2)), None);
}

#[test]
fn reassembly_budget_is_shared_across_groups() {
    let mut groups = Reassembler::default();
    groups.push(part(1, 0, 2));
    for i in 0..512 {
        let mut frame = part(2, i, 513);
        frame.payload = Some(vec![0; 32768]);
        assert!(groups.push(frame).is_none());
    }
    assert!(groups.push(part(2, 512, 513)).is_none());
    assert!(groups.push(part(1, 1, 2)).is_none());
}

#[tokio::test]
async fn pinned_rpc_reassembles_transport_and_body_chunks() {
    let fake = FakeGateway::bind().await;
    let upload = vec![42; 100_000];
    let server = fake.serve(0, |service, req| {
        assert!(req.headers.iter().any(|h| h.key == "x-request-id"));
        let mut head = ApplicationResponse {
            status: 201,
            headers: vec![Header {
                key: "X-Test".into(),
                value: "yes".into(),
            }],
            body: b"ok".to_vec(),
            end_body: true,
        };
        match (service, req.verb.as_str(), req.path.as_str()) {
            (ServiceType::Daemon, "POST", "/chat/stream") => {
                assert_eq!(req.body, upload);
                assert!(req.headers.iter().any(|h| h.key == "content-type"));
                vec![FrameKind::Response(head)]
            }
            (ServiceType::Sentinel, "GET", "/approvals") => {
                head.end_body = false;
                vec![
                    FrameKind::Response(head),
                    FrameKind::BodyChunk(BodyChunk {
                        data: vec![7; 120_000],
                        end_body: false,
                    }),
                    FrameKind::BodyChunk(BodyChunk {
                        data: vec![8; 60_000],
                        end_body: true,
                    }),
                ]
            }
            _ => panic!("unexpected route"),
        }
    });
    let client = async {
        let (mut gw, key) = Gateway::open(endpoint(&fake.base), Some(fake.public), |_| async {
            panic!("unexpected wake")
        })
        .await
        .unwrap();
        assert_eq!(key, fake.public);
        for (route, body) in [(CHAT_STREAM, &upload[..]), (APPROVALS, &[][..])] {
            let (status, headers, bytes) = gw
                .request(route.service, route.verb, route.path, &[], body, LIMIT)
                .await
                .unwrap();
            assert_eq!(status, 201);
            assert_eq!(headers, [("x-test".into(), "yes".into())]);
            if body.is_empty() {
                assert_eq!(
                    bytes,
                    [b"ok".to_vec(), vec![7; 120_000], vec![8; 60_000]].concat()
                );
            } else {
                assert_eq!(bytes, b"ok");
            }
        }
    };
    assert_eq!(paired(client, server).await.1, Outcome::Connected);
}

#[tokio::test]
async fn body_chunk_before_response_head_is_a_protocol_error() {
    let fake = FakeGateway::bind().await;
    let server = fake.serve(0, |_, _| {
        vec![
            FrameKind::BodyChunk(BodyChunk {
                data: b"early".to_vec(),
                end_body: false,
            }),
            FrameKind::Response(ApplicationResponse {
                status: 200,
                end_body: true,
                ..Default::default()
            }),
        ]
    });
    let client = async {
        let (mut gw, _) = Gateway::open(endpoint(&fake.base), Some(fake.public), |_| async {
            panic!("unexpected wake")
        })
        .await
        .unwrap();
        let route = APPROVALS;
        gw.request(route.service, route.verb, route.path, &[], &[], LIMIT)
            .await
            .unwrap_err()
            .kind
    };
    assert_eq!(paired(client, server).await.0, "protocol");
}

#[tokio::test]
async fn pin_mismatch_closes_before_msg3() {
    let fake = FakeGateway::bind().await;
    let mut wrong = fake.public;
    wrong[0] ^= 1;
    let client = async {
        Gateway::open(endpoint(&fake.base), Some(wrong), |_| async { Ok(()) })
            .await
            .err()
            .unwrap()
            .kind
    };
    let result = paired(client, fake.serve(0, |_, _| unreachable!())).await;
    assert_eq!(result, ("pin_mismatch", Outcome::BeforeMsg3));
}

#[tokio::test]
async fn first_pin_after_two_502s_wakes_once() {
    let fake = FakeGateway::bind().await;
    let mut wakes = 0;
    let mut reconnects = 0;
    let client = async {
        let (_, key) = Gateway::open(endpoint(&fake.base), None, |action| {
            match action {
                super::gateway::Recovery::Wake => wakes += 1,
                super::gateway::Recovery::Reconnect => reconnects += 1,
            }
            async { Ok(()) }
        })
        .await
        .unwrap();
        key
    };
    let result = paired(client, fake.serve(2, |_, _| unreachable!())).await;
    assert_eq!(result, (fake.public, Outcome::Connected));
    assert_eq!(wakes, 1);
    assert_eq!(reconnects, 2);
}
