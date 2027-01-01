//! Ported from oheasy `rust/src/muse/gateway.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use futures_util::StreamExt;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs, pki_types::PrivatePkcs8KeyDer};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request};

use super::super::testing::FakeGateway;
use super::super::tests::{endpoint, paired};
use super::super::wire::{FrameKind, ServiceType};
use super::Gateway;

#[tokio::test]
async fn early_close_retries_once_with_nonce() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("ws://{}", listener.local_addr().unwrap());
    let server = async {
        for size in [32, 66] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let first = ws.next().await.unwrap().unwrap().into_data();
            assert_eq!(first.len(), size);
            ws.close(None).await.unwrap();
        }
    };
    let client = Gateway::open(endpoint(&base), None, |action| async move {
        assert!(matches!(action, super::Recovery::Reconnect));
        Ok(())
    });
    assert_eq!(
        paired(client, server).await.0.err().unwrap().kind,
        "handshake_closed"
    );
}

#[tokio::test]
async fn self_signed_wss_fails_certificate_verification() {
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![identity.cert.der().clone()], key.into())
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("wss://{}", listener.local_addr().unwrap());
    let server = async {
        let (socket, _) = listener.accept().await.unwrap();
        assert!(
            TlsAcceptor::from(std::sync::Arc::new(config))
                .accept(socket)
                .await
                .is_err()
        );
    };
    let client = Gateway::open(endpoint(&base), None, |_| async { Ok(()) });
    let error = paired(client, server).await.0.err().unwrap();
    assert_eq!(error.kind, "tls_cert");
}

#[test]
fn plaintext_only_accepts_loopback_hosts() {
    for base in ["ws://127.0.0.1", "ws://[::1]", "ws://localhost"] {
        assert!(endpoint(base).url().is_ok());
    }
    for base in [
        "ws://127.0.0.2",
        "ws://localhost.example",
        "ws://localhost@example.org",
        "http://localhost",
    ] {
        assert_eq!(endpoint(base).url().unwrap_err().kind, "bad_input");
    }
}

#[tokio::test]
async fn upgrade_reflection_never_exposes_token_or_url() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("ws://{}", listener.local_addr().unwrap());
    let server = async {
        let (socket, _) = listener.accept().await.unwrap();
        let result = accept_hdr_async(socket, |req: &Request, _| {
            let path = req.uri().to_string();
            assert_eq!(
                path,
                "/v1/noise?vm_id=test-vm&auth_token=test-marker%2B%2F%3D&app_id=hatch-web"
            );
            let mut error = ErrorResponse::new(Some(path));
            *error.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
            Err(error)
        })
        .await;
        assert!(result.is_err());
    };
    let client = Gateway::open(endpoint(&base), None, |_| async { Ok(()) });
    let error = paired(client, server).await.0.err().unwrap();
    assert_eq!(error.kind, "unauthorized");
    for marker in ["test-marker", "auth_token", "/v1/noise", &base] {
        assert!(!format!("{error} {error:?}").contains(marker));
    }
}

#[tokio::test]
async fn failed_write_may_have_been_sent_only_from_the_last_frame_on() {
    for (size, written) in [(10, true), (100_000, false)] {
        let fake = FakeGateway::bind().await;
        let server = fake.serve(0, |_, _| -> Vec<FrameKind> { panic!("no request arrives") });
        let client = async {
            let (mut gateway, _) = Gateway::open(endpoint(&fake.base), None, |_| async { Ok(()) })
                .await
                .unwrap();
            // Every write after this fails.
            let connection = gateway.connection.as_mut().unwrap();
            connection.ws.close(None).await.unwrap();
            let body = vec![1; size];
            let limit = std::time::Duration::from_secs(10);
            let error = gateway
                .request(
                    ServiceType::Daemon,
                    "POST",
                    "/chat/stream",
                    &[],
                    &body,
                    limit,
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("write failed"), "{error}");
            assert_eq!(gateway.written, written, "{size} bytes");
        };
        paired(client, server).await;
    }
}
