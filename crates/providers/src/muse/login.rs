//! Cookie paste only. Never put the cookie in argv, environment or daemon IPC.
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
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
        Some(agent) => return Err(crate::unsupported("muse", agent.transport).into()),
        None => Settings::parse(&toml::Table::new())?,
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
    let cookie = tokio::task::spawn_blocking(prompt)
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

fn terminal_error() -> LoginError {
    LoginError::Failed("cannot read a single hidden Cookie line from the terminal".into())
}

fn stty(args: &[&str]) -> Result<String, LoginError> {
    let output = Command::new("/bin/stty")
        .args(args)
        .stdin(Stdio::inherit())
        .output()
        .map_err(|_| terminal_error())?;
    if !output.status.success() {
        return Err(terminal_error());
    }
    String::from_utf8(output.stdout).map_err(|_| terminal_error())
}

struct Restore(String);

impl Drop for Restore {
    fn drop(&mut self) {
        if stty(&[self.0.trim()]).is_err() {
            eprintln!("terminal restore failed; run `stty sane`");
        }
        eprintln!();
    }
}

fn prompt() -> Result<String, LoginError> {
    let _restore = Restore(stty(&["-g"])?);
    // Read control bytes directly so Ctrl-C also unwinds through Restore. Avoid
    // canonical-mode truncation of long browser Cookie headers on macOS.
    stty(&[
        "-echo", "-icanon", "-isig", "-iexten", "min", "1", "time", "0",
    ])?;
    eprint!("Muse Cookie (hidden): ");
    io::stderr().flush().map_err(|_| terminal_error())?;
    let mut line = Vec::new();
    let mut buffer = [0; 4096];
    let mut input = io::stdin().lock();
    loop {
        let n = input.read(&mut buffer).map_err(|_| terminal_error())?;
        if n == 0 || line.len() + n > 65536 {
            return Err(terminal_error());
        }
        line.extend_from_slice(&buffer[..n]);
        if buffer[..n].contains(&b'\n') {
            // Drain a multi-line paste while echo is still off. Never leave a
            // second line queued for the shell when the login command returns.
            stty(&["min", "0", "time", "1"])?;
            let mut extra = false;
            while input.read(&mut buffer).map_err(|_| terminal_error())? != 0 {
                extra = true;
            }
            if extra || line.last() != Some(&b'\n') {
                return Err(terminal_error());
            }
            line.pop();
            return String::from_utf8(line).map_err(|_| terminal_error());
        }
        if buffer[..n].iter().any(u8::is_ascii_control) {
            return Err(terminal_error());
        }
    }
}
