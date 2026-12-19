//! `nunchi route`: list kill-switch state and re-enable a route after a person confirms it.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, bail};
use nunchi_core::ipc::Client;

use crate::terminal_text;

pub async fn list(client: &Client) -> anyhow::Result<()> {
    for route in client.routes().await? {
        let agent = terminal_text(&route.agent);
        match route.disabled {
            None => println!("{agent}\t{}\tenabled", route.transport),
            Some(block) => println!(
                "{agent}\t{}\tdisabled\t{}\t{}",
                route.transport,
                block.changed_ms,
                terminal_text(&block.reason)
            ),
        }
    }
    Ok(())
}

/// Shows the stored reason and re-enables only after `yes` is typed at a terminal.
pub async fn enable(client: &Client, agent: &str) -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("`nunchi route enable` needs an interactive terminal to confirm; refusing");
    }
    let routes = client.routes().await?;
    let Some(route) = routes.into_iter().find(|route| route.agent == agent) else {
        bail!("unknown agent `{}`", terminal_text(agent));
    };
    let Some(block) = route.disabled else {
        bail!(
            "agent `{}` route `{}` is already enabled",
            terminal_text(agent),
            route.transport
        );
    };
    println!(
        "agent `{}` route `{}` was turned off by the kill switch:\n  {}",
        terminal_text(agent),
        route.transport,
        terminal_text(&block.reason)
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
    let route = client.enable_route(agent, block.changed_ms).await?;
    println!(
        "agent `{}` route `{}` enabled",
        terminal_text(&route.agent),
        route.transport
    );
    Ok(())
}
