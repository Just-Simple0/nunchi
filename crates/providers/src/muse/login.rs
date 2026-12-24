//! Cookie paste only. Never put the cookie in argv, environment or daemon IPC.
use std::io::{self, IsTerminal};
use std::path::Path;
use std::sync::Arc;

use clap::Parser;
use nunchi_core::{config::Config, model::Transport};

use super::{MuseError, Settings, session::Session};
use crate::{LoginError, keychain::Keychain};

#[derive(Parser)]
#[command(
    name = "nunchi login muse",
    about = "Paste a Muse Cookie line at a terminal (input hidden)"
)]
struct Args {
    /// User-Agent of the browser that issued the cookie
    #[arg(long)]
    user_agent: Option<String>,
}

impl From<MuseError> for LoginError {
    fn from(error: MuseError) -> Self {
        Self::Failed(error.to_string())
    }
}

fn session(home: &Path) -> Result<Session, LoginError> {
    let settings = match Config::load(home)?.agents.get("muse") {
        Some(agent) if agent.transport == Transport::Private => Settings::parse(&agent.extra)?,
        _ => Settings::parse(&toml::Table::new())?,
    };
    Ok(Session::new(settings, Arc::new(Keychain), home))
}

pub async fn login(args: &[String], home: &Path) -> Result<(), LoginError> {
    let args = Args::try_parse_from(
        std::iter::once("nunchi login muse").chain(args.iter().map(String::as_str)),
    )
    .map_err(|err| match err.kind() {
        clap::error::ErrorKind::DisplayHelp => LoginError::Usage(err),
        _ => LoginError::Failed("invalid options; see `nunchi login muse -- --help`".into()),
    })?;
    if !io::stdin().is_terminal() {
        return Err(LoginError::Failed("Muse login requires a TTY".into()));
    }
    let session = session(home)?;
    let cookie =
        tokio::task::spawn_blocking(|| crate::terminal::hidden_line("Muse Cookie (hidden): "))
            .await
            .map_err(|_| LoginError::Failed("terminal task failed".into()))??;
    session.save(&cookie, args.user_agent).await?;
    println!("logged in to Muse; session saved in the macOS keychain");
    Ok(())
}

pub async fn logout(home: &Path) -> Result<(), LoginError> {
    if session(home)?.logout().await? {
        println!("deleted the local Muse keychain item");
    } else {
        println!("no stored Muse session");
    }
    println!("server-side revoke is unavailable; log out in the Muse browser session too");
    Ok(())
}
