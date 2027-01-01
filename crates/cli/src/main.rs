mod dots;
mod inbox;
mod launchd;
mod route;
mod service;
#[cfg(test)]
mod testing;

use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use launchd::{Instance, Job, Log};
use nunchi_core::config::Config;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, MAX_WAIT, STOP_LIMIT, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{EventKind, HistoryQuery, Task, TaskState};
use nunchi_core::text::reveal;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::Instant;

/// What a stopped daemon still gets to finish a ledger or Keychain write that already began.
const LEFTOVER_LIMIT: Duration = Duration::from_secs(5);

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
    /// Send a task to an agent. With --wait, exits like `wait`
    Ask {
        /// The agent's name, as `nunchi agents` lists it
        agent: String,
        /// The text of the task
        prompt: String,
        /// Wait for the task to finish before returning
        #[arg(long)]
        wait: bool,
        /// Seconds to wait with --wait
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// Your own name for this one request: 1 to 128 ASCII characters without spaces, no
        /// secrets. Asking the same agent again with the same key and prompt returns the task it
        /// already made, also a failed one, and sends nothing. The same key with another prompt
        /// is an error; use a new key to run a task again
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
    /// Wait for a task to finish. Exits 0 if it completed, 1 if it failed, 3 if it is still
    /// unfinished when the time runs out
    Wait {
        /// The task's id, as `ask` printed it
        task_id: String,
        /// Seconds to wait before reporting the current state
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// Show a task's current state
    Status {
        /// The task's id, as `ask` printed it
        task_id: String,
    },
    /// Show recorded events, newest last
    History {
        /// Only the events of this agent
        #[arg(long)]
        agent: Option<String>,
        /// Only the events whose text contains this; approval events are not searched
        #[arg(long)]
        search: Option<String>,
        /// Show at most this many events, 1 to 1000
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// List the agents the daemon can reach
    Agents,
    /// List approvals agents are waiting on, without their details; read and answer them in the
    /// agent's own app
    Approvals {
        /// Include answered, expired, superseded and closed approvals
        #[arg(long)]
        all: bool,
    },
    /// Serve the web dashboard on this computer
    Web {
        /// Do not open the browser; only print the address
        #[arg(long)]
        no_open: bool,
        /// Override browser and terminal language (ko or en).
        #[arg(long, value_name = "ko|en")]
        lang: Option<nunchi_web::Lang>,
        /// Port to listen on; without it a free one is picked. Another local program that
        /// held a fixed port earlier can leave a page in the browser that reads the login code.
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Keep the daemon and the agents' servers running as macOS LaunchAgents
    #[command(subcommand)]
    Service(service::Command),
    /// Run the hub daemon in the foreground
    Daemon {
        /// Run as a launchd job: log to a file
        #[arg(long, hide = true)]
        launchd: bool,
    },
    /// Log in to an agent; the session goes to the OS keychain (e.g. `login pickle --phone`).
    /// `login slack` stores the bot token that every agent on the slack transport shares
    Login {
        /// The agent to log in to, or `slack`
        agent: String,
        /// The agent's login options; see `nunchi login <agent> --help`
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Revoke an agent's session and delete it from the OS keychain; `logout slack` deletes the
    /// shared Slack bot token
    Logout {
        /// The agent to log out of, or `slack`
        agent: String,
    },
    /// Inspect or re-enable agent routes turned off by the kill switch
    Route {
        #[command(subcommand)]
        command: RouteCommand,
    },
    /// Issue a token or run a loopback inbox server
    #[command(subcommand)]
    Inbox(inbox::Command),
    /// Start the Dots bridge or display its OAuth consent key
    #[command(subcommand)]
    Dots(dots::Command),
    /// Serve the MCP tools over stdio
    Mcp,
}

#[derive(Subcommand)]
enum RouteCommand {
    /// Show each agent's active route and whether it is disabled
    List,
    /// Re-enable a disabled route after reviewing its reason (interactive only)
    Enable {
        /// The agent whose route was turned off
        agent: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let (log, result) = match start_job(&cli.command) {
        Ok(log) => (log.clone(), run(cli, log).await),
        Err(err) => (None, Err(err)),
    };
    match result {
        Ok(code) => code,
        Err(err) => {
            let text = format!("{err:#}");
            eprintln!("nunchi: {}", terminal_text(&text));
            // launchd discards stderr.
            if let Some(log) = log {
                log.error(&text);
            }
            ExitCode::FAILURE
        }
    }
}

/// Prepares a process launchd runs and returns its log file; `None` for every other command.
fn start_job(command: &Command) -> anyhow::Result<Option<Log>> {
    let job = match command {
        Command::Daemon { launchd: true } => Job::Daemon,
        Command::Inbox(inbox::Command::Serve {
            agent,
            launchd: true,
        }) => {
            anyhow::ensure!(!agent.contains('/'), "invalid agent id");
            Job::Inbox(agent.clone())
        }
        Command::Dots(dots::Command::Serve { launchd: true }) => dots::job(),
        _ => return Ok(None),
    };
    let home = nunchi_core::home_dir()?;
    nunchi_core::prepare_home(&home)?;
    // Before anything else can fail, so a run that never gets its socket leaves no record.
    let removed = Instance::remove(&job, &home);
    let log = Log::open(&job.log_path(&home))?;
    log.record_panics();
    removed.inspect_err(|err| log.error(&format!("{err:#}")))?;
    Ok(Some(log))
}

async fn run(cli: Cli, log: Option<Log>) -> anyhow::Result<ExitCode> {
    let home = nunchi_core::home_dir()?;
    let client = Client::new(nunchi_core::socket_path(&home));
    // Line breaks in answers and hints on stderr are for a person; scripts read the piped form.
    let terminal = std::io::stdout().is_terminal();
    let outcome: anyhow::Result<()> = match cli.command {
        Command::Daemon { .. } => daemon(&home, log).await,
        Command::Service(command) => {
            tokio::task::spawn_blocking(move || service::run(command, &home)).await?
        }
        Command::Dots(command) => {
            tokio::task::spawn_blocking(move || dots::run(command, &home)).await?
        }
        Command::Inbox(command) => {
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_env_filter("nunchi::inbox=info");
            match log {
                Some(log) => subscriber.with_writer(log).init(),
                None => subscriber.with_writer(std::io::stderr).init(),
            }
            inbox::run(command, client).await
        }
        Command::Mcp => {
            // stdout carries the MCP protocol; logs must go to stderr.
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
                )
                .init();
            nunchi_mcp::serve_stdio(client)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        }
        Command::Web {
            port,
            lang,
            no_open,
        } => {
            let options = nunchi_web::Options {
                port,
                lang,
                no_open,
            };
            Ok(nunchi_web::run(client, options).await?)
        }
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
            idempotency_key,
        } => {
            let key = idempotency_key.as_deref();
            let submission = client.ask_once(&agent, &prompt, key).await.map_err(|err| {
                let unknown =
                    nunchi_core::Error::UnknownProvider(agent.as_str().into()).for_delivery();
                match &err {
                    nunchi_core::Error::Remote(text) if terminal && *text == unknown => {
                        anyhow::anyhow!("{}; `nunchi agents` lists the names", text.shown())
                    }
                    _ => ask_failed(err, key.is_some()),
                }
            })?;
            let task = submission.task;
            if submission.existing {
                eprintln!(
                    "nunchi: this call sent nothing new; an earlier one with this key made task {}, \
                     whose current state follows",
                    terminal_text(&task.id)
                );
            }
            if !wait {
                print_task(&task, terminal);
                print_next_step(&task, terminal);
                return Ok(ExitCode::SUCCESS);
            }
            let task = wait_for_task(Duration::from_secs(timeout), |slice| {
                client.wait(&task.id, slice)
            })
            .await
            .with_context(|| {
                format!(
                    "task {id} was submitted, but waiting for it failed; do not ask again, \
                     check it with `nunchi wait {id}`",
                    id = task.id
                )
            })?;
            print_task(&task, terminal);
            print_next_step(&task, terminal);
            return Ok(waited(task.state));
        }
        Command::Status { task_id } => {
            print_task(&client.status(&task_id).await?, terminal);
            Ok(())
        }
        Command::Wait { task_id, timeout } => {
            let task = wait_for_task(Duration::from_secs(timeout), |slice| {
                client.wait(&task_id, slice)
            })
            .await?;
            print_task(&task, terminal);
            print_next_step(&task, terminal);
            return Ok(waited(task.state));
        }
        Command::History {
            agent,
            search,
            limit,
        } => {
            let filtered = agent.is_some() || search.is_some();
            // A match or a limit would tell what a hidden text says, so a search skips them.
            let exclude_kinds = match search {
                Some(_) => EventKind::hidden_kinds(),
                None => Vec::new(),
            };
            let events = client
                .history(HistoryQuery {
                    agent,
                    search,
                    exclude_kinds,
                    limit,
                    ..Default::default()
                })
                .await?;
            if terminal && events.is_empty() {
                eprintln!(
                    "{}",
                    if filtered {
                        "no events match"
                    } else {
                        "no events recorded"
                    }
                );
            }
            for event in events {
                let text = if event.kind.hides_text() {
                    "(approval details: see the agent's app or nunchi web)".into()
                } else {
                    terminal_text(event.text.raw())
                };
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    event.seq,
                    terminal_text(&event.agent),
                    terminal_text(&event.task_id),
                    event.kind.as_str(),
                    text
                );
            }
            Ok(())
        }
        Command::Approvals { all } => {
            let approvals = client.approvals(all).await?;
            if terminal && approvals.is_empty() {
                eprintln!(
                    "{}",
                    if all {
                        "no approvals recorded"
                    } else {
                        "no approvals are waiting"
                    }
                );
            }
            let listed = !approvals.is_empty();
            for approval in approvals {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    terminal_text(&approval.id),
                    terminal_text(&approval.agent),
                    terminal_text(&approval.task_id),
                    approval.kind.as_str(),
                    approval.state.as_str(),
                    approval.options.len()
                );
            }
            if terminal && listed {
                eprintln!(
                    "read and answer it in the agent's own app; `nunchi web` shows the question"
                );
            }
            Ok(())
        }
        Command::Route { command } => match command {
            RouteCommand::List => route::list(&client).await,
            RouteCommand::Enable { agent } => route::enable(&client, &agent).await,
        },
        Command::Login { agent, args } => {
            match nunchi_providers::login(&agent, &args, &home).await {
                Err(nunchi_providers::LoginError::Usage(usage)) => usage.exit(),
                result => Ok(result?),
            }
        }
        Command::Logout { agent } => Ok(nunchi_providers::logout(&agent, &home).await?),
    };
    outcome.map(|()| ExitCode::SUCCESS)
}

/// The exit code after waiting for a task that is now in `state`. Clap exits with 2 on a usage
/// error, so an unfinished task gets 3.
fn waited(state: TaskState) -> ExitCode {
    match state {
        TaskState::Completed => ExitCode::SUCCESS,
        TaskState::Failed => ExitCode::FAILURE,
        TaskState::Submitted
        | TaskState::Working
        | TaskState::InputRequired
        | TaskState::AwaitingApproval => ExitCode::from(3),
    }
}

/// A reply lost after the request left may hide an accepted task, so say so before a resend.
fn ask_failed(err: nunchi_core::Error, keyed: bool) -> anyhow::Error {
    let unknown = err.is_outcome_unknown();
    let err = anyhow::Error::new(err);
    if !unknown {
        return err;
    }
    err.context(if keyed {
        "the task may have been submitted; check `nunchi history` first, then ask again with the \
         same --idempotency-key and prompt. If the task failed as `not sent`, use a new key"
    } else {
        "the task may have been submitted; check `nunchi history` before asking again \
         (next time, --idempotency-key makes asking again safe)"
    })
}

async fn wait_for_task<F>(
    timeout: Duration,
    mut wait: impl FnMut(Duration) -> F,
) -> nunchi_core::Result<Task>
where
    F: Future<Output = nunchi_core::Result<Task>>,
{
    let start = Instant::now();
    let mut remaining = timeout;
    loop {
        let task = wait(remaining.min(MAX_WAIT)).await?;
        remaining = timeout.saturating_sub(start.elapsed());
        if task.state.is_terminal() || remaining.is_zero() {
            return Ok(task);
        }
        // IPC carries whole milliseconds; avoid polling with a zero-length final slice.
        remaining = remaining.max(Duration::from_millis(1));
    }
}

async fn daemon(home: &Path, log: Option<Log>) -> anyhow::Result<()> {
    let subscriber = tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
    );
    let launchd = log.is_some();
    match log {
        Some(log) => subscriber.with_ansi(false).with_writer(log).init(),
        None => subscriber.init(),
    }
    nunchi_core::prepare_home(home).with_context(|| format!("preparing {}", home.display()))?;
    let socket = nunchi_core::socket_path(home);
    let server = Server::bind(&socket).await?;
    if launchd {
        Instance::record(&Job::Daemon, home)?;
    }
    let providers = nunchi_providers::build(&Config::load(home)?, home)?;
    let ledger = Ledger::open(&nunchi_core::ledger_path(home))?;
    let hub = Arc::new(Hub::new(ledger, providers)?);
    let shutdown = daemon_shutdown_signal(STOP_LIMIT + LEFTOVER_LIMIT, Arc::downgrade(&hub))?;
    tracing::info!(socket = %socket.display(), "nunchi daemon listening");
    server.run(hub, shutdown).await?;
    tracing::info!("nunchi daemon stopped");
    Ok(())
}

/// [`shutdown_signal`] for the daemon; `limit` later the process ends even if it is not done. Runs
/// on a thread of its own, because an adapter that never awaits can hold every thread of the
/// runtime, and dropping the runtime waits for it.
fn daemon_shutdown_signal(
    limit: Duration,
    hub: Weak<Hub>,
) -> anyhow::Result<impl Future<Output = ()>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let signalled = {
        let _runtime = runtime.enter();
        shutdown_signal()?
    };
    let (stop, stopped) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        runtime.block_on(async {
            signalled.await;
            // Nobody listens once the daemon has failed on its own.
            let _ = stop.send(());
            tokio::time::sleep(limit).await;
        });
        tracing::error!("something in the daemon did not stop in time; ending the process");
        // Gone once `Server::run` has returned; it has then done this itself.
        if let Some(hub) = hub.upgrade() {
            hub.mark_found_blocks();
        }
        std::process::exit(1);
    });
    Ok(async move {
        if stopped.await.is_err() {
            tracing::error!("the signal listener is gone; stopping");
        }
    })
}

fn shutdown_signal() -> anyhow::Result<impl Future<Output = ()>> {
    let mut terminate =
        signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

/// Asks at the terminal; anything but `yes` is a no. Blocks, so call it off the runtime.
fn confirm(question: &str) -> anyhow::Result<bool> {
    print!("{question} Type `yes` to confirm: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("reading the confirmation")?;
    Ok(line.trim() == "yes")
}

/// Replaces `path` atomically with a file only the user can read.
fn write_private(path: &Path, contents: &str) -> anyhow::Result<()> {
    let dir = path.parent().context("no parent directory")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(contents.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

fn remove_if_present(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(err).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn print_task(task: &Task, terminal: bool) {
    print!("{}", task_text(task, terminal));
}

/// The task's row, then its answer and its error. Piped, each of those stays on one line. On a
/// terminal their lines are shown as lines, all indented so that none can pass for a row.
fn task_text(task: &Task, terminal: bool) -> String {
    let mut output = format!(
        "{}\t{}\t{}\n",
        terminal_text(&task.id),
        terminal_text(&task.agent),
        task.state.as_str()
    );
    if let Some(result) = &task.result {
        if terminal {
            output.push_str(&indented(result.raw()));
        } else {
            output.push_str(&terminal_text(result.raw()));
            output.push('\n');
        }
    }
    if let Some(error) = &task.error {
        if terminal {
            output.push_str("error:\n");
            output.push_str(&indented(error.raw()));
        } else {
            output.push_str(&format!("error: {}\n", terminal_text(error.raw())));
        }
    }
    output
}

/// Each line of `text`, escaped and indented.
fn indented(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for line in text.lines() {
        let start = output.len();
        output.push_str("  ");
        output.push_str(&terminal_text(line));
        // A terminal that takes the direction from the first strong character would move the
        // indent of a right-to-left line to the right; a leading left-to-right mark prevents it.
        if output[start..].chars().any(is_right_to_left) {
            output.insert(start, '\u{200e}');
        }
        output.push('\n');
    }
    output
}

/// Whether `ch` is in a block whose characters are right-to-left by default, or in Apple's
/// private-use area, where macOS makes some characters right-to-left.
fn is_right_to_left(ch: char) -> bool {
    matches!(
        ch,
        '\u{590}'..='\u{8ff}'
            | '\u{fb1d}'..='\u{fdff}'
            | '\u{fe70}'..='\u{feff}'
            | '\u{f860}'..='\u{f8ff}'
            | '\u{10800}'..='\u{10fff}'
            | '\u{1e800}'..='\u{1efff}'
    )
}

fn print_next_step(task: &Task, terminal: bool) {
    if let Some(step) = next_step(task).filter(|_| terminal) {
        eprintln!("{step}");
    }
}

/// What to do about a task that has not finished.
fn next_step(task: &Task) -> Option<String> {
    let wait = format!("`nunchi wait {}`", terminal_text(&task.id));
    match task.state {
        TaskState::Submitted | TaskState::Working => Some(format!("next: {wait}")),
        TaskState::InputRequired | TaskState::AwaitingApproval => {
            Some(format!("next: answer in the agent's own app, then {wait}"))
        }
        TaskState::Completed | TaskState::Failed => None,
    }
}

/// Escapes control characters, line breaks and tabs included: agent text is untrusted and
/// must not forge table rows or columns in the tab-separated output. What [`reveal`] writes out
/// is escaped too.
fn terminal_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for ch in reveal(text).chars() {
        if ch.is_control() {
            output.extend(ch.escape_default());
        } else {
            output.push(ch);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_core::model::{Capabilities, Delivery, Transport};
    use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};

    #[test]
    fn web_opens_by_default_unless_the_user_opts_out() {
        for (args, expected) in [
            (vec!["nunchi", "web"], false),
            (vec!["nunchi", "web", "--no-open"], true),
        ] {
            let Command::Web { no_open, .. } = Cli::try_parse_from(args).unwrap().command else {
                panic!("not the web command");
            };
            assert_eq!(no_open, expected);
        }
    }

    #[test]
    fn web_picks_a_free_port_unless_one_is_given() {
        let port = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Web { port, .. } => port,
            _ => panic!("not the web command"),
        };
        assert_eq!(port(&["nunchi", "web"]), 0);
        assert_eq!(port(&["nunchi", "web", "--port", "4321"]), 4321);
    }

    /// Reports a block and never lets its thread go; signals once it has.
    struct Spins(std::sync::mpsc::Sender<()>);

    #[async_trait::async_trait]
    impl Provider for Spins {
        fn id(&self) -> &str {
            "spins"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                delivery: Delivery::Sync,
                transport: Transport::Private,
                wakeable: true,
                files: false,
                approvals: false,
            }
        }

        async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
            sink.state().block_found("account suspended");
            self.0.send(()).unwrap();
            loop {
                std::hint::spin_loop();
            }
        }
    }

    fn spinning_hub(home: &Path) -> (Arc<Hub>, std::sync::mpsc::Receiver<()>) {
        let (held, hold) = std::sync::mpsc::channel();
        let ledger = Ledger::open(&nunchi_core::ledger_path(home)).unwrap();
        let hub = Hub::new(ledger, vec![Arc::new(Spins(held))]).unwrap();
        (Arc::new(hub), hold)
    }

    /// The child can only leave through the signal thread: its one runtime thread is never free.
    #[test]
    fn a_stop_signal_ends_a_daemon_whose_runtime_is_stuck_and_keeps_its_block() {
        const STUCK: &str = "NUNCHI_TEST_STUCK";
        let Some(home) = std::env::var_os(STUCK) else {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .env(STUCK, home.path())
                .args(["--exact", std::thread::current().name().unwrap()])
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(1));
            let (hub, _) = spinning_hub(home.path());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let block = runtime.block_on(hub.routes()).unwrap().remove(0).disabled;
            assert_eq!(
                block.expect("the block was lost").reason,
                "account suspended"
            );
            return;
        };
        // Only ends a test that hangs.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(3);
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (hub, hold) = spinning_hub(Path::new(&home));
        let stopped = {
            let _runtime = runtime.enter();
            daemon_shutdown_signal(Duration::ZERO, Arc::downgrade(&hub)).unwrap()
        };
        runtime.block_on(hub.submit("spins", "x")).unwrap();
        hold.recv().unwrap();
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
            .unwrap();
        runtime.block_on(stopped);
        drop(runtime);
    }

    #[tokio::test(start_paused = true)]
    async fn long_wait_uses_remaining_time_and_stops_on_completion() {
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        let pending = ledger.create_task("test", "hello").unwrap();
        let total = Duration::from_secs(1250);
        let start = Instant::now();
        let mut requests = Vec::new();
        let done = wait_for_task(total, |slice| {
            requests.push(slice.as_secs());
            let mut task = pending.clone();
            let complete = requests.len() == 3;
            async move {
                if complete {
                    task.state = TaskState::Completed;
                } else {
                    tokio::time::advance(slice).await;
                }
                Ok(task)
            }
        })
        .await
        .unwrap();
        assert_eq!(requests, [600, 600, 50]);
        assert_eq!(done.state, TaskState::Completed);
        assert_eq!(start.elapsed(), Duration::from_secs(1200));
    }

    #[tokio::test(start_paused = true)]
    async fn pending_wait_uses_full_timeout_including_zero() {
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        let pending = ledger.create_task("test", "hello").unwrap();
        for seconds in [0, 601] {
            let start = Instant::now();
            let total = Duration::from_secs(seconds);
            let task = wait_for_task(total, |slice| {
                let task = pending.clone();
                async move {
                    tokio::time::advance(slice.min(MAX_WAIT)).await;
                    Ok(task)
                }
            })
            .await
            .unwrap();
            assert_eq!(start.elapsed(), total);
            assert_eq!(task, pending);
        }
    }

    #[test]
    fn every_argument_in_help_has_a_description() {
        fn check(command: &clap::Command) {
            for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                let help = arg.get_help();
                assert!(help.is_some(), "{} {}", command.get_name(), arg.get_id());
            }
            command.get_subcommands().for_each(check);
        }
        check(&<Cli as clap::CommandFactory>::command());
    }

    fn task_in(state: TaskState) -> Task {
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        let mut task = ledger.create_task("echo", "hello").unwrap();
        task.state = state;
        task
    }

    #[test]
    fn an_answer_on_a_terminal_keeps_its_lines_and_cannot_forge_a_row() {
        let mut task = task_in(TaskState::Failed);
        task.result = Some(
            "첫 줄\r\n\t둘째\x1b[2J\rt-1\techo\tcompleted\nt-2\techo\u{2028}x\u{2029}y".into(),
        );
        task.error = Some("one\ntwo".into());
        let row = format!("{}\techo\tfailed\n", task.id);
        assert_eq!(
            task_text(&task, true),
            format!(
                "{row}  첫 줄\n  \\t둘째\\u{{1b}}[2J\\rt-1\\techo\\tcompleted\n  \
                 t-2\\techo\\u{{2028}}x\\u{{2029}}y\nerror:\n  one\n  two\n"
            )
        );
        task.result = Some("a\nb".into());
        assert_eq!(
            task_text(&task, false),
            format!("{row}a\\nb\nerror: one\\ntwo\n")
        );
        // Marks that can move the indent or reorder a line are shown; an emoji stays whole.
        task.error = None;
        task.result = Some(
            "\u{200f}\u{200e}\u{61c}a\u{202e}1\u{202c}\u{2067}b\u{2069}\u{200b}c-d\n👩\u{200d}❤\u{fe0f}\u{200c}".into(),
        );
        assert_eq!(
            task_text(&task, true),
            format!(
                "{row}  \\u{{200f}}\\u{{200e}}\\u{{61c}}a\\u{{202e}}1\\u{{202c}}\\u{{2067}}b\\u{{2069}}\\u{{200b}}c-d\n  \
                 👩\u{200d}❤\u{fe0f}\u{200c}\n"
            )
        );
        // A right-to-left line gets a left-to-right mark first, so its indent stays on the left.
        let lines = ["\u{70f}x", "שלום", "مرحبا", "\u{661}\u{662}", "\u{f883}"];
        task.result = Some(lines.join("\n").into());
        let marked: String = lines.map(|line| format!("\u{200e}  {line}\n")).concat();
        assert_eq!(task_text(&task, true), format!("{row}{marked}"));
        assert_eq!(
            task_text(&task, false),
            format!("{row}{}\n", lines.join("\\n"))
        );
    }

    #[test]
    fn only_an_unfinished_task_has_a_next_step() {
        for (state, unfinished, needs_answer) in [
            (TaskState::Submitted, true, false),
            (TaskState::Working, true, false),
            (TaskState::InputRequired, true, true),
            (TaskState::AwaitingApproval, true, true),
            (TaskState::Completed, false, false),
            (TaskState::Failed, false, false),
        ] {
            let task = task_in(state);
            let step = next_step(&task);
            assert_eq!(step.is_some(), unfinished, "{state:?}");
            let step = step.unwrap_or_default();
            let wait = format!("nunchi wait {}", task.id);
            assert_eq!(step.contains(&wait), unfinished, "{state:?}");
            assert_eq!(step.contains("own app"), needs_answer, "{state:?}");
        }
    }

    #[test]
    fn terminal_escapes_controls_and_row_breaks_but_preserves_unicode() {
        assert_eq!(
            terminal_text("테스트\x1b[34m파랑\x1b[0m\r\x07\x7f\u{9b}\n\t🌊"),
            "테스트\\u{1b}[34m파랑\\u{1b}[0m\\r\\u{7}\\u{7f}\\u{9b}\\n\\t🌊"
        );
        assert!(!terminal_text("답\nt-1\tpickle\tcompleted").contains(['\n', '\t']));
        // What cannot be seen or turns the text around is shown; letters and emoji stay.
        assert_eq!(
            terminal_text("a\u{202e}b\u{2066}\u{200b}\u{feff}\u{2028}\u{2029}c"),
            "a\\u{202e}b\\u{2066}\\u{200b}\\u{feff}\\u{2028}\\u{2029}c"
        );
        let kept = "한글 👩\u{200d}❤\u{fe0f}\u{200c} שלום مرحبا";
        assert_eq!(terminal_text(kept), kept);
        let selected = "❤\u{fe0e} 漢\u{e0100} ᠠ\u{180b} 🏴\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
        assert_eq!(terminal_text(selected), selected);
        assert_eq!(
            terminal_text("a\u{fe0e}가\u{e0100}b\u{180b}c\u{e0067}"),
            "a\\u{fe0e}가\\u{e0100}b\\u{180b}c\\u{e0067}"
        );
    }
}
