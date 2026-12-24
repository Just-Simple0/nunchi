//! `nunchi login slack`: the one bot token of a home, whichever assistants use the transport.
//! It comes from a hidden terminal prompt only, never argv, environment or a pipe.

use std::io::{self, IsTerminal};
use std::path::Path;
use std::sync::Arc;

use clap::Parser;
use nunchi_core::config::Config;
use nunchi_core::model::Transport;
use reqwest::Url;

use super::client::{Client, Identity};
use super::settings::production;
use super::{Settings, token_account};
use crate::LoginError;
use crate::keychain::{Keychain, SecretStore};

#[derive(Parser)]
#[command(
    name = "nunchi login slack",
    about = "Paste the Slack app's bot token (xoxb-) at a terminal, input hidden. \
             Every agent with transport = \"slack\" uses it."
)]
struct Args {}

fn failed(error: impl std::fmt::Display) -> LoginError {
    LoginError::Failed(error.to_string())
}

/// The settings of every agent on the `slack` transport; none before config.toml uses it.
fn configured(home: &Path) -> Result<Vec<Settings>, LoginError> {
    let config = Config::load(home)?;
    let slack = config
        .agents
        .iter()
        .filter(|(_, section)| section.transport == Transport::Slack);
    Ok(slack
        .map(|(id, section)| Settings::parse(id, &section.extra))
        .collect::<Result<_, _>>()?)
}

/// The server the token is for.
fn server(agents: &[Settings]) -> Result<Url, LoginError> {
    let base = agents
        .first()
        .map_or_else(production, |agent| agent.base.clone());
    if agents.iter().any(|agent| agent.base != base) {
        return Err(LoginError::Failed(
            "agents on the slack transport must share one base_url".into(),
        ));
    }
    Ok(base)
}

pub async fn login(args: &[String], home: &Path) -> Result<(), LoginError> {
    Args::try_parse_from(
        std::iter::once("nunchi login slack").chain(args.iter().map(String::as_str)),
    )
    .map_err(|err| match err.kind() {
        clap::error::ErrorKind::DisplayHelp => LoginError::Usage(err),
        // The arguments may hold a token, so they are not repeated.
        _ => LoginError::Failed(
            "`nunchi login slack` takes no options; paste the token at the prompt".into(),
        ),
    })?;
    if !io::stdin().is_terminal() {
        return Err(LoginError::Failed("Slack login requires a TTY".into()));
    }
    nunchi_core::prepare_home(home)?;
    let agents = configured(home)?;
    let base = server(&agents)?;
    if base != production() {
        eprintln!(
            "config.toml sets base_url: the token goes to the test server {base}, not to Slack"
        );
    }
    let token = tokio::task::spawn_blocking(|| {
        crate::terminal::hidden_line("Slack bot token (xoxb-, hidden): ")
    })
    .await
    .map_err(|_| LoginError::Failed("terminal task failed".into()))??;
    let identity = save(&agents, &token, Arc::new(Keychain), home).await?;
    println!(
        "logged in to Slack workspace {:?} as {:?}; bot token saved in the macOS keychain",
        identity.team, identity.user
    );
    println!(
        "every agent with transport = \"slack\" uses it; other transports keep their own logins \
         and keys"
    );
    Ok(())
}

/// Stores the token once Slack has confirmed it.
pub(super) async fn save(
    agents: &[Settings],
    token: &str,
    store: Arc<dyn SecretStore>,
    home: &Path,
) -> Result<Identity, LoginError> {
    let token = token.trim().to_owned();
    if token.len() > 512
        || !token.strip_prefix("xoxb-").is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(LoginError::Failed(
            "not a Slack bot token: copy the Bot User OAuth Token that starts with xoxb-".into(),
        ));
    }
    let base = server(agents)?;
    let identity = Client::new(&base, token.clone())
        .map_err(failed)?
        .identity()
        .await
        .map_err(failed)?;
    if agents.iter().any(|agent| agent.user == identity.user_id) {
        return Err(LoginError::Failed(
            "slack_user in config.toml is the nunchi bot itself; use the assistant's user id"
                .into(),
        ));
    }
    let account = token_account(home, &base).map_err(failed)?;
    tokio::task::spawn_blocking(move || {
        store.set(&account, &token).map_err(failed)?;
        // `security -i` can report success without persisting the item.
        if store.get(&account).map_err(failed)?.as_deref() != Some(token.as_str()) {
            return Err(LoginError::Failed(
                "the Keychain did not keep the Slack bot token".into(),
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| LoginError::Failed("Keychain task failed".into()))??;
    Ok(identity)
}

/// Deletes this home's token for Slack whatever the config says now, and for a test server it names.
pub(super) fn forget(
    agents: &[Settings],
    store: &dyn SecretStore,
    home: &Path,
) -> Result<bool, LoginError> {
    let mut existed = false;
    for base in std::iter::once(production()).chain(agents.iter().map(|agent| agent.base.clone())) {
        let account = token_account(home, &base).map_err(failed)?;
        existed |= store.delete(&account).map_err(failed)?;
    }
    Ok(existed)
}

pub async fn logout(home: &Path) -> Result<(), LoginError> {
    logout_from(Arc::new(Keychain), home).await
}

pub(super) async fn logout_from(
    store: Arc<dyn SecretStore>,
    home: &Path,
) -> Result<(), LoginError> {
    // A broken config must not keep the real token here.
    let (agents, unread) = match configured(home) {
        Ok(agents) => (agents, None),
        Err(err) => (Vec::new(), Some(err)),
    };
    let home = home.to_owned();
    let existed = tokio::task::spawn_blocking(move || forget(&agents, &*store, &home))
        .await
        .map_err(|_| LoginError::Failed("Keychain task failed".into()))??;
    if existed {
        println!(
            "deleted the local Slack bot token; logins and keys of other transports were not touched"
        );
    } else if unread.is_none() {
        println!("no stored Slack bot token for this home");
    }
    println!(
        "the token itself stays valid: revoke it in Slack (https://api.slack.com/apps, your app, \
         OAuth & Permissions)"
    );
    match unread {
        None => Ok(()),
        Some(err) => Err(LoginError::Failed(format!(
            "no token for Slack itself is stored now, but one for a test server may be, because \
             the settings cannot be read; fix config.toml and run `nunchi logout slack` again: \
             {err}"
        ))),
    }
}
