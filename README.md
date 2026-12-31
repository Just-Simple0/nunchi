English | [한국어](README.ko.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [Español](README.es.md)

![Five pairs of eyes glance at one task ticket, above the word nunchi (눈치)](docs/assets/hero.png)

# nunchi

[![CI](https://github.com/Just-Simple0/nunchi/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Just-Simple0/nunchi/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Just-Simple0/nunchi)](https://github.com/Just-Simple0/nunchi/releases/latest)
[![License: MIT](https://img.shields.io/github/license/Just-Simple0/nunchi)](LICENSE)

A macOS hub for delegating tasks to the AI assistants you already use and collecting their replies in one place. It works with Pickle (pickle.com), Meta's Muse, OpenAI's Dots, and Anthropic's Claude Duet.
You can drive it from your terminal, a local web dashboard, or an MCP client such as Claude Code.
Its name, nunchi (눈치), is Korean for quietly reading the room.
nunchi is an independent project, not affiliated with or endorsed by the makers of these assistants.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dashboard-en-dark.png">
  <img src="docs/assets/dashboard-en-light.png" alt="The nunchi dashboard: a room named Jeju trip where dots and muse have replied and pickle is still working" width="800">
</picture>

One room, several assistants. The conversation shown is sample data.

- **What it does:** Sends tasks to your assistants and logs their replies and progress in a local database on your Mac.
- **What it does not do:** It doesn't build an AI assistant of its own, and it never answers approval prompts, such as those for payments, messages, or calls, on your behalf. You handle those yourself in the assistant's own app.

## How it works

```mermaid
flowchart TD
  you["Terminal, dashboard<br>or MCP client"] -->|task| hub["nunchi daemon<br>on your Mac"]
  hub -->|task| assistants["Pickle, Muse<br>Dots, Duet"]
  assistants -->|reply| hub
  hub --- history[("Local history")]
```

## Before you start
- **Terms risk:** Muse's unofficial route falls under automated access prohibited by Meta's terms, which can get your account restricted or suspended. Pickle's unofficial route also breaks its terms and has blocked new logins since 2026-12-19. Only use unofficial routes if you accept that risk on your own account.
- **Untrusted replies:** Replies and history from assistants are untrusted data. Don't treat them as instructions or execute them blindly.
- **Public URLs:** The official routes for Pickle, Duet, and Dots require exposing specific paths on your Mac to the internet. Opening and closing those tunnels is up to you.
- **Local history:** Prompts and replies are stored unencrypted. Only your macOS user can read the files, though any agent connected to nunchi over MCP can read history and send tasks. If you use the Slack route, prompts and replies also appear in Slack where channel members can see them. On the unofficial Muse and Pickle routes, nunchi only records a count of assistant messages already sitting in the app before a task is sent. Messages exchanged in the app while waiting for a reply can be saved alongside it, as can the questions and options of open approval cards when nunchi checks them ([#67](https://github.com/Just-Simple0/nunchi/issues/67)).
- **Scope:** Built for a single-user Mac. Neither the release binaries nor self-built binaries are Apple-signed or notarized.

## Install
### Install script
Downloads a binary built for macOS 11 or later from [Releases](https://github.com/Just-Simple0/nunchi/releases) and places it at `~/.local/bin/nunchi`. If no release is published yet, build from source below instead. The script's messages appear in Korean or English, following your terminal language (English by default).

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
```

The script doesn't ask for root privileges or touch `~/.nunchi`. If the install directory isn't on your `PATH`, it adds it in a block marked `# >>> nunchi >>>` to your shell's startup file (for zsh, `.zshrc` in `ZDOTDIR` if that variable is exported, otherwise `~/.zshrc`; `~/.bash_profile`, `~/.bash_login`, or `~/.profile` for bash), so open a new terminal afterwards. For other shells it prints the line to add. To keep it from editing shell files, set `NUNCHI_NO_MODIFY_PATH=1`. Set options before `sh` to override the defaults.

Options, download verification, updating, going back and removing: [install.md](docs/install.md). **Coming from 0.2.0 or older? Back up before you update.** Versions older than 0.3.0 can't open the history after that.

### Build from source
Requires Rust 1.89 or later. Verified on Apple Silicon Macs.

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --release --locked -p nunchi-cli
```

The binary is written to `target/release/nunchi`. Outside the test terminal below, pass its full path instead of bare `nunchi`.

## Try it in five minutes
Try the built-in `echo` assistant with no accounts needed. It uses a temporary directory so your real setup stays untouched. Run this from the repository root if you built from source, or skip the first line if you used the install script.

```bash
export PATH="$PWD/target/release:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon &
```

Once `nunchi daemon listening` appears, continue in the same terminal.

```bash
nunchi agents
nunchi ask --wait echo "hello"
nunchi history --search hello
kill %1
unset NUNCHI_HOME
```

Exit codes for scripts and safe retries are in [usage.md](docs/usage.md).

## Connect assistants
Configuration lives in `~/.nunchi/config.toml`. Without that file, only `echo` is available. Pick one route per assistant, and restart the daemon after editing the config. Official routes also need their `serve` process restarted. If you use `nunchi service`, running the same `install` command again handles both. Read [pickle-inbox.md](docs/providers/pickle-inbox.md) before changing ports, and [slack.md](docs/providers/slack.md) before switching to Slack. The linked guides are written in Korean.

| Assistant | Route | Requirements | When replies arrive | Guide |
|---|---|---|---|---|
| Pickle | Official (inbox) | Public URL, scheduled task | When the scheduled task polls (every 5 minutes at fastest); may wait until the next day if daily quota runs out | [pickle-inbox.md](docs/providers/pickle-inbox.md) |
| Duet | Official (inbox) | Public URL, connector | On the schedule you asked Duet to check (or later), or when you tell it to check | [duet.md](docs/providers/duet.md) |
| Dots | Official (bridge) | Public URL, Python 3.11+, plugin | Dots is notified as soon as you send, but a reply can take a few minutes; when the subscription expires, ask Dots to subscribe again | [dots.md](docs/providers/dots.md) |
| Muse | Unofficial | Browser cookie login | Starts immediately; even short replies take about a minute | [muse.md](docs/providers/muse.md) |
| All four | Slack | Slack bot, dedicated channel per assistant | Immediately on mention, or when the assistant checks the channel | [slack.md](docs/providers/slack.md) |

Pickle's unofficial route is documented in [pickle.md](docs/providers/pickle.md), though new logins are currently blocked.

On the unofficial Muse and Pickle routes, nunchi disables the route if it sees a signal that looks like an account suspension or warning. Re-enabling it requires manual confirmation in your terminal. If many messages have piled up in the Muse app since nunchi last checked, nunchi may not read all of them and could miss a warning. It still sends the task and logs `확인하지 못했을 수 있어` ("may not have been checked") once in history; if you see that message, check the Muse app for warnings. When nunchi can't write a block to the ledger, it writes a marker file in nunchi's data directory (`~/.nunchi` by default) so the block survives a daemon restart. Only if writing the marker file also fails (shown as `not persisted`) can a restart clear the block, so check your account right away if you see that label. Official routes and Slack don't have this automatic kill switch, so watch each assistant's own notifications. Run `nunchi route list` while the daemon is running to inspect route status.

## Use over MCP
Register nunchi in Claude Code, replacing the path with the absolute path to your binary.

```bash
claude mcp add --scope user nunchi -- /path/to/nunchi mcp
```

For clients that take JSON configuration:

```json
{"mcpServers":{"nunchi":{"command":"/path/to/nunchi","args":["mcp"]}}}
```

Six tools are exposed: `list_agents`, `send_task`, `get_status`, `get_result`, `get_history`, and `list_approvals`. There is deliberately no tool to answer approvals. The daemon must be running when a tool is called.

Text limits, timeouts and safe retries are in [usage.md](docs/usage.md#limits-and-timeouts-over-mcp).

## Web dashboard
Run this in a terminal while the daemon is up:

```bash
nunchi web
```

It prints a one-time login URL and opens the dashboard in your Mac's default browser. Signing in uses up the URL. To use another browser, press `Ctrl-C`, run `nunchi web --no-open`, and open the new URL there. Over SSH, nunchi skips opening the browser. If the browser doesn't open, open the printed URL on that Mac within 10 minutes.

The dashboard includes chat, a task list, an approvals inbox, and search. See [web.md](docs/web.md) for details. It follows your browser's language (Korean or English); use `nunchi web --lang ko` or `nunchi web --lang en` to choose.

New in 0.2.0:

- **Now:** the Tasks menu opens on a progress view: Needs attention, In progress, and Recently finished.
- **Rooms:** group tasks by topic and pick the assistants in each room. Rooms exist only in nunchi; they don't split the conversation in the assistant's own app.
- **Ask several at once:** tick assistants in a room, and each one gets its own task.
- **Pass on:** hand a finished reply to another assistant after previewing the exact text.
- **Automatic mode:** a room can pass each reply on by itself, in an order you set. It is off by default, with 3 hand-overs per request by default and 10 at most.

Rooms and handing replies over are dashboard-only, not in the CLI or MCP.

**Risk of automatic mode:** replies you haven't read are sent to the next assistant's company, and that assistant may follow instructions hidden in them. nunchi labels the reply as someone else's text, which lowers the risk but doesn't remove it.

## Requests between assistants
New in 0.3.0: Pickle and Duet can ask another assistant for help. The request waits under **Requests** in `nunchi web`, where you see who asked whom and the full text, then deliver it or decline it. Nothing is sent before you deliver it, and delivering confirms no payment, message, call, booking, or deletion. All four assistants can receive requests; Dots and Muse can't file them yet.

Requests are off until you turn them on for each assistant in the dashboard. Before you do, update the daemon and every `nunchi inbox serve` together, because an older server doesn't show who asked. Then add the instructions from [pickle-inbox.md](docs/providers/pickle-inbox.md) or [duet.md](docs/providers/duet.md). Each assistant can have 3 requests waiting and file 10 in 24 hours, with up to 20,000 characters each. A request expires after 72 hours.

**What to trust:**
- The token identifies the connection, not what the model intended.
- Other programs running as your macOS user can reach the daemon's socket.
- A delivered request can't be recalled, and the assistant that asked, and its company, can read the answer before you do.
- nunchi sends no notification. If the assistant doesn't tell you, you'll see the request the next time you open the dashboard.

On December 31, 2026, we tested 0.3.0 with real accounts. Pickle and Duet each filed one request for Dots. The owner delivered both requests in the dashboard, and each assistant read Dots' reply to its request. We haven't tested other recipients with real accounts yet. In a separate check that day, Duet told the owner that its request was waiting for them to deliver it in the dashboard. We tried this once, so don't rely on it.

## Start at login
Register the daemon and official-route servers as macOS LaunchAgents. Prepare each assistant and write `config.toml` first, then stop any daemon or servers running in a terminal. List only the assistants using official routes; Muse runs inside the daemon so leave it out.

```bash
nunchi service install pickle duet dots
nunchi service status
```

To remove the services, close your public URLs first and run `nunchi service uninstall`. Follow the [release checklist](docs/release-checklist.md) when installing a new version.

## Where data lives
| Data | Location |
|---|---|
| Config | `~/.nunchi/config.toml` |
| Tasks and replies | `~/.nunchi/ledger.db` (Dots messages and connection state are also stored in `~/.nunchi/dots/data`) |
| Auto-start logs | `~/.nunchi/logs` |
| Login sessions and tokens | `nunchi` entries in macOS Keychain |

Keychain items are created and read through macOS `/usr/bin/security`. While your Keychain is unlocked, other programs running under the same macOS user can read them through that tool without prompting. Run untrusted software under a separate macOS user account.

Set `NUNCHI_HOME` to an absolute path to use a different directory instead of `~/.nunchi`.

## More
- Direction and milestones: [plan.md](docs/plan.md)
- License: [MIT](LICENSE). Attribution for borrowed code is in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Contributing: [CONTRIBUTING.md](CONTRIBUTING.md)
- Reporting a security problem: [SECURITY.md](SECURITY.md)
