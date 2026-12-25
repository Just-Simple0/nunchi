//! Kakao login for Pickle accounts that signed up with Kakao: PKCE in the browser, the
//! `kakao<key>://oauth` redirect caught by a temporary scheme handler (or pasted by the
//! user), then the Kakao `id_token` exchanged for a Pickle session.
//!
//! Ported from oheasy `rust/src/api.rs` (`kakao_start`, `parse_redirect`,
//! `kakao_finish`) at commit 90356628 (MIT License, Copyright (c) 2026 fivetaku); the
//! Kakao app key and KA header are facts oheasy took from junhoyeo/openpickle (MIT).
//! See THIRD_PARTY_NOTICES.md.

use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, Url};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::api::read_body;
use super::handler::Swap;
use super::session::Session;
use crate::LoginError;

/// The Pickle iOS app's public Kakao native app key; it is not a secret.
const APP_KEY: &str = "41aae57a320049f89503212f8452b399";
const KA: &str = "sdk/2.24.4 sdk_type/swift os/ios-18.1 lang/ko-KR res/1179x2556 device/iPhone origin/com.pickle.client appPkg/com.pickle.client";
const REDIRECT_WAIT: Duration = Duration::from_secs(600);

fn scheme() -> String {
    format!("kakao{APP_KEY}")
}

fn redirect_uri() -> String {
    format!("{}://oauth", scheme())
}

fn failed(text: impl Into<String>) -> LoginError {
    LoginError::Failed(text.into())
}

pub(crate) async fn login(session: &Session, home: &Path) -> Result<Value, LoginError> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|err| failed(format!("no randomness: {err}")))?;
    let verifier = URL_SAFE_NO_PAD.encode(random);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let authorize = Url::parse_with_params(
        "https://kauth.kakao.com/oauth/authorize",
        [
            ("response_type", "code"),
            ("client_id", APP_KEY),
            ("redirect_uri", &redirect_uri()),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("ka", KA),
        ],
    )
    .expect("static authorize url");

    let redirect_file = home.join("kakao-redirect.txt");
    remove_quietly(&redirect_file);
    let swap = Swap::begin(home, &redirect_file, &scheme()).map_err(failed)?;
    eprintln!("Kakao login: {authorize}");
    if std::process::Command::new("/usr/bin/open")
        .arg(authorize.as_str())
        .status()
        .is_err()
    {
        eprintln!("could not open the browser; open the address above yourself");
    }
    eprintln!(
        "Finish the login in the browser and allow it to open the link. If nothing happens, \
         paste the final {}://oauth?code=... address here and press Enter.",
        scheme()
    );
    let redirect = wait_for_redirect(&redirect_file).await;
    swap.restore();
    remove_quietly(&redirect_file);
    let code = parse_redirect(&redirect?)?;

    let response = session
        .api()
        .http()
        .post("https://kauth.kakao.com/oauth/token")
        .header("KA", KA)
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", APP_KEY),
            ("redirect_uri", &redirect_uri()),
            ("code", &code),
            ("code_verifier", &verifier),
            ("ios_bundle_id", "com.pickle.client"),
        ])
        .send()
        .await
        .map_err(|err| {
            failed(format!(
                "Kakao token exchange failed: {}",
                err.without_url()
            ))
        })?;
    if !response.status().is_success() {
        return Err(failed(format!(
            "Kakao token exchange failed: HTTP {}",
            response.status()
        )));
    }
    let body = read_body(response)
        .await
        .map_err(|_| failed("the Kakao token answer broke off or is larger than 16 MiB"))?;
    let tokens: Value = serde_json::from_slice(&body)
        .map_err(|_| failed("Kakao token exchange returned no JSON"))?;
    let id_token = tokens
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(|| failed("Kakao returned no id_token"))?;
    let api = session.api();
    let request = api
        .request(Method::POST, "/api/login-sessions", None)
        .json(&json!({
            "provider": "kakao",
            "kind": "id_token",
            "id_token": id_token,
        }));
    Ok(api.send(request).await?)
}

fn remove_quietly(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("warning: could not remove {}: {err}", path.display());
    }
}

/// Waits for the handler app to write the redirect, or for a pasted line on stdin.
/// stdin is read on a detached thread so an unanswered read never keeps the process alive.
async fn wait_for_redirect(file: &Path) -> Result<String, LoginError> {
    let (pasted, mut lines) = tokio::sync::mpsc::channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() && !line.trim().is_empty() {
            // The receiver is gone once the redirect file won; nothing to report then.
            let _ = pasted.blocking_send(line);
        }
    });
    let deadline = Instant::now() + REDIRECT_WAIT;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(file)
            && !text.trim().is_empty()
        {
            return Ok(text);
        }
        tokio::select! {
            Some(line) = lines.recv() => return Ok(line),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    Err(failed("no Kakao redirect arrived within 10 minutes"))
}

/// The authorization code from our redirect address, or a bare pasted code.
fn parse_redirect(text: &str) -> Result<String, LoginError> {
    let text = text.trim();
    if !text.contains("://") {
        return match text {
            "" => Err(failed("the code is empty")),
            code => Ok(code.to_owned()),
        };
    }
    let url = Url::parse(text).map_err(|_| failed("could not read the redirect address"))?;
    if url.scheme() != scheme() || url.host_str() != Some("oauth") {
        return Err(failed("that is not the Kakao login redirect address"));
    }
    if let Some((_, error)) = url.query_pairs().find(|(key, _)| key == "error") {
        return Err(failed(format!("Kakao login was refused: {error}")));
    }
    let codes: Vec<String> = url
        .query_pairs()
        .filter(|(key, _)| key == "code")
        .map(|(_, code)| code.into_owned())
        .collect();
    match codes.as_slice() {
        [code] if !code.is_empty() => Ok(code.clone()),
        _ => Err(failed("the redirect must carry exactly one code")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_must_be_ours_with_one_code() {
        let ours = format!("{}?code=FAKECODE", redirect_uri());
        assert_eq!(parse_redirect(&ours).unwrap(), "FAKECODE");
        assert_eq!(parse_redirect(" RAWCODE\n").unwrap(), "RAWCODE");
        for bad in [
            "https://evil.example/oauth?code=X".to_owned(),
            format!("{}://other?code=X", scheme()),
            format!("{}?code=A&code=B", redirect_uri()),
            format!("{}?error=access_denied", redirect_uri()),
        ] {
            assert!(parse_redirect(&bad).is_err(), "{bad}");
        }
    }
}
