//! `nunchi login pickle` and `nunchi logout pickle`. Login runs in the CLI process and
//! writes only to the secret store; the daemon never receives login data. Phone numbers
//! and SMS codes are never stored or logged.
//!
//! Login flow ported from oheasy `rust/src/api.rs` (`phone_start`, `phone_finish`) at
//! commit 90356628 (MIT License, Copyright (c) 2026 fivetaku); see THIRD_PARTY_NOTICES.md.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use clap::Parser;
use nunchi_core::config::Config;
use nunchi_core::model::Transport;
use reqwest::Method;
use serde_json::{Value, json};

use super::api::{Api, ApiError};
use super::keychain::Keychain;
use super::session::{Logout, Session};
use super::settings::Settings;
use crate::LoginError;

#[derive(Parser)]
#[command(
    name = "nunchi login pickle",
    about = "Log in to Pickle and keep the session in the macOS keychain"
)]
struct Args {
    /// Log in with a code sent by SMS. Without NUMBER it is asked for at the terminal,
    /// which keeps it out of the shell history
    #[arg(
        long,
        value_name = "NUMBER",
        num_args = 0..=1,
        conflicts_with = "kakao",
        required_unless_present = "kakao"
    )]
    phone: Option<Option<String>>,
    /// Log in with Kakao in the browser (for accounts that signed up with Kakao)
    #[arg(long)]
    kakao: bool,
}

impl From<ApiError> for LoginError {
    fn from(err: ApiError) -> Self {
        LoginError::Failed(err.to_string())
    }
}

impl From<nunchi_core::Error> for LoginError {
    fn from(err: nunchi_core::Error) -> Self {
        LoginError::Failed(err.to_string())
    }
}

pub async fn login(args: &[String], home: &Path) -> Result<(), LoginError> {
    let args = Args::try_parse_from(
        std::iter::once("nunchi login pickle").chain(args.iter().map(String::as_str)),
    )?;
    let session = session(home)?;
    let issued = match args.phone {
        Some(Some(phone)) => phone_login(&session, &phone).await?,
        Some(None) => phone_login(&session, &prompt_line("Phone number: ").await?).await?,
        None => super::kakao::login(&session, home).await?,
    };
    session.issue(&issued).await?;
    println!(
        "logged in to Pickle; the session is in the macOS keychain (service nunchi, account {})",
        session.account()
    );
    Ok(())
}

pub async fn logout(home: &Path) -> Result<(), LoginError> {
    match session(home)?.logout().await? {
        Logout::NoSession => println!("no stored Pickle session"),
        Logout::Revoked => println!("logged out of Pickle and deleted the keychain item"),
        Logout::RevokeFailed(err) => {
            eprintln!(
                "warning: Pickle did not confirm the revoke ({err}); the local session was deleted"
            );
        }
    }
    Ok(())
}

/// Uses the daemon's `[agents.pickle]` settings when Pickle is configured for the
/// private transport, so login talks to the same backend profile.
fn session(home: &Path) -> Result<Session, LoginError> {
    let settings = match Config::load(home)?.agents.get("pickle") {
        Some(agent) if agent.transport == Transport::Private => Settings::parse(&agent.extra)?,
        _ => Settings::default(),
    };
    nunchi_core::prepare_home(home)?;
    Ok(Session::new(Api::new(&settings)?, Arc::new(Keychain), home))
}

async fn phone_login(session: &Session, raw: &str) -> Result<Value, LoginError> {
    let api = session.api();
    let request = api
        .request(Method::POST, "/api/login-sessions/phone-code", None)
        .json(&json!({ "phone": phone_number(raw)?, "region": "KR" }));
    let pending = match api.send(request).await {
        Ok(pending) => pending,
        Err(ApiError::Status {
            status: 409,
            code: Some(code),
            method,
        }) if code == "phone_taken" => {
            return Err(LoginError::Failed(match method.as_deref() {
                Some("kakao") => {
                    "this number signed up with Kakao: run `nunchi login pickle --kakao`".into()
                }
                Some(method) => format!(
                    "this number signed up with `{method}` login, which nunchi does not support"
                ),
                None => "this number is registered with another login method".into(),
            }));
        }
        Err(err) => return Err(err.into()),
    };
    let pending_id = pending
        .get("pending_id")
        .filter(|id| !id.is_null())
        .ok_or(ApiError::Malformed("no pending_id in the SMS response"))?;
    let code = prompt_line("SMS code: ").await?;
    let request = api
        .request(Method::POST, "/api/login-sessions", None)
        .json(&json!({
            "kind": "phone_code",
            "pending_id": pending_id,
            "code": code,
        }));
    Ok(api.send(request).await?)
}

fn phone_number(raw: &str) -> Result<String, LoginError> {
    let compact: String = raw.chars().filter(|ch| !matches!(ch, ' ' | '-')).collect();
    let number = match compact.strip_prefix('0') {
        Some(national) => format!("+82{national}"),
        None => compact,
    };
    let digits = number.strip_prefix('+').unwrap_or("");
    if digits.len() >= 8 && digits.chars().all(|ch| ch.is_ascii_digit()) {
        Ok(number)
    } else {
        Err(LoginError::Failed(
            "expected a phone number such as 010-0000-0000 or +82100000000".into(),
        ))
    }
}

async fn prompt_line(prompt: &str) -> Result<String, LoginError> {
    eprint!("{prompt}");
    std::io::stderr().flush().ok();
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await
    .map_err(|_| LoginError::Failed("reading the terminal failed".into()))?
    .map_err(|err| LoginError::Failed(format!("reading the terminal: {err}")))?;
    let line = line.trim().to_owned();
    if line.is_empty() {
        return Err(LoginError::Failed("no input".into()));
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_flag_takes_an_optional_number() {
        let parse = |args: &[&str]| {
            Args::try_parse_from(std::iter::once("nunchi login pickle").chain(args.iter().copied()))
        };
        assert_eq!(parse(&["--phone"]).unwrap().phone, Some(None));
        assert_eq!(
            parse(&["--phone", "010-0000-0000"]).unwrap().phone,
            Some(Some("010-0000-0000".into()))
        );
        assert_eq!(parse(&["--kakao"]).unwrap().phone, None);
        assert!(parse(&[]).is_err());
        assert!(parse(&["--phone", "--kakao"]).is_err());
    }

    #[test]
    fn phone_numbers_normalise_to_international_form() {
        assert_eq!(phone_number("010-0000-0000").unwrap(), "+821000000000");
        assert_eq!(phone_number("+82 10 0000 0000").unwrap(), "+821000000000");
        for bad in ["", "abc", "+82", "1234-5678"] {
            assert!(phone_number(bad).is_err(), "{bad}");
        }
    }
}
