use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{HistoryQuery, Task};
use tokio::signal::unix::{SignalKind, signal};

#[derive(Parser)]
#[command(
    name = "nunchi",
    version,
    about = "Delegate tasks to your AI assistants"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the hub daemon in the foreground
    Daemon,
    /// List the agents the daemon can reach
    Agents,
    /// Send a task to an agent
    Ask {
        agent: String,
        prompt: String,
        /// Wait for the task to finish before returning
        #[arg(long)]
        wait: bool,
        /// Seconds to wait with --wait
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// Show a task's current state
    Status { task_id: String },
    /// Wait for a task to finish
    Wait {
        task_id: String,
        /// Seconds to wait before reporting the current state
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// Show recorded events, newest last
    History {
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nunchi: {}", terminal_text(&format!("{err:#}")));
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let home = nunchi_core::home_dir()?;
    let client = Client::new(nunchi_core::socket_path(&home));
    match cli.command {
        Command::Daemon => daemon(&home).await,
        Command::Agents => {
            for agent in client.agents().await? {
                let caps = agent.capabilities;
                println!(
                    "{}\tdelivery={} transport={} wakeable={}",
                    terminal_text(&agent.id),
                    caps.delivery.as_str(),
                    caps.transport.as_str(),
                    caps.wakeable
                );
            }
            Ok(())
        }
        Command::Ask {
            agent,
            prompt,
            wait,
            timeout,
        } => {
            let task = client.ask(&agent, &prompt).await?;
            let task = if wait {
                client.wait(&task.id, Duration::from_secs(timeout)).await?
            } else {
                task
            };
            print_task(&task);
            Ok(())
        }
        Command::Status { task_id } => {
            print_task(&client.status(&task_id).await?);
            Ok(())
        }
        Command::Wait { task_id, timeout } => {
            print_task(&client.wait(&task_id, Duration::from_secs(timeout)).await?);
            Ok(())
        }
        Command::History {
            agent,
            search,
            limit,
        } => {
            for event in client
                .history(HistoryQuery {
                    agent,
                    search,
                    limit,
                })
                .await?
            {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    event.seq,
                    terminal_text(&event.agent),
                    terminal_text(&event.task_id),
                    event.kind.as_str(),
                    terminal_text(&event.text)
                );
            }
            Ok(())
        }
    }
}

async fn daemon(home: &Path) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    nunchi_core::prepare_home(home).with_context(|| format!("preparing {}", home.display()))?;
    let socket = nunchi_core::socket_path(home);
    let server = Server::bind(&socket).await?;
    let ledger = Ledger::open(&nunchi_core::ledger_path(home))?;
    let hub = Arc::new(Hub::new(ledger, nunchi_providers::builtin())?);
    let mut terminate =
        signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
    tracing::info!(socket = %socket.display(), "nunchi daemon listening");
    server
        .run(hub, async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        })
        .await?;
    tracing::info!("nunchi daemon stopped");
    Ok(())
}

fn print_task(task: &Task) {
    println!(
        "{}\t{}\t{}",
        terminal_text(&task.id),
        terminal_text(&task.agent),
        task.state.as_str()
    );
    if let Some(result) = &task.result {
        println!("{}", terminal_text(result));
    }
    if let Some(error) = &task.error {
        println!("error: {}", terminal_text(error));
    }
}

fn terminal_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t') {
            output.extend(ch.escape_default());
        } else {
            output.push(ch);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::terminal_text;

    #[test]
    fn terminal_escapes_controls_but_preserves_unicode_and_layout() {
        assert_eq!(
            terminal_text("테스트\x1b[34m파랑\x1b[0m\r\x07\x7f\u{9b}\n\t🌊"),
            "테스트\\u{1b}[34m파랑\\u{1b}[0m\\r\\u{7}\\u{7f}\\u{9b}\n\t🌊"
        );
    }
}
