//! `nunchi route`: list kill-switch state and re-enable a route after a person confirms it.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, bail};
use nunchi_core::ipc::{Client, OfflineLedger};
use nunchi_core::model::{BlockSource, RouteBlock};

use crate::terminal_text;

pub async fn list(client: &Client) -> anyhow::Result<()> {
    for route in client.routes().await? {
        let agent = terminal_text(&route.agent);
        match route.disabled {
            None => println!("{agent}\t{}\tenabled", route.transport),
            Some(block) => {
                let state = match block.source {
                    BlockSource::Ledger | BlockSource::Memory => "disabled",
                    BlockSource::Unreadable => "unknown",
                };
                println!(
                    "{agent}\t{}\t{state}\t{}\t{}",
                    route.transport,
                    block.changed_ms,
                    describe(&block)
                );
            }
        }
    }
    Ok(())
}

fn describe(block: &RouteBlock) -> String {
    let reason = terminal_text(&block.reason);
    match block.source {
        BlockSource::Ledger => reason,
        BlockSource::Memory => {
            format!("{reason} (not persisted: the ledger refused it; cleared by a daemon restart)")
        }
        BlockSource::Unreadable => format!("{reason} (treated as disabled)"),
    }
}

/// Shows the stored reason and re-enables only after `yes` is typed at a terminal.
pub async fn enable(home: &std::path::Path, agent: &str) -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("`nunchi route enable` needs an interactive terminal to confirm; refusing");
    }
    let offline =
        OfflineLedger::try_open(home)?.context("stop the daemon before re-enabling a route")?;
    let providers = nunchi_providers::build(&nunchi_core::config::Config::load(home)?, home)?;
    let Some(provider) = providers.iter().find(|provider| provider.id() == agent) else {
        bail!("unknown agent `{}`", terminal_text(agent));
    };
    let transport = provider.capabilities().transport;
    let Some(block) = offline.ledger().route_block(agent, transport)? else {
        bail!(
            "agent `{}` route `{}` is already enabled",
            terminal_text(agent),
            transport
        );
    };
    drop(offline);
    println!(
        "agent `{}` route `{}` was turned off by the kill switch:\n  {}",
        terminal_text(agent),
        transport,
        describe(&block)
    );
    print!("Re-enable it? Type `yes` to confirm: ");
    std::io::stdout().flush()?;
    let answer = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|_| line)
    })
    .await?
    .context("reading the confirmation")?;
    if answer.trim() != "yes" {
        bail!("not confirmed; the route stays disabled");
    }
    let offline = OfflineLedger::try_open(home)?.context("daemon started; route stays disabled")?;
    if !offline
        .ledger()
        .enable_route(agent, transport, block.changed_ms)?
    {
        bail!("route changed; the confirmed block was not cleared");
    }
    println!(
        "agent `{}` route `{transport}` enabled",
        terminal_text(agent)
    );
    Ok(())
}
