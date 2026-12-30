English | [한국어](README.ko.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [Español](README.es.md)

![Five pairs of eyes glance at one task ticket, above the word nunchi (눈치)](docs/assets/hero.png)

# nunchi

A macOS hub for delegating tasks to the AI assistants you already use and collecting their replies in one place. It works with Pickle (pickle.com), Meta's Muse, OpenAI's Dots, and Anthropic's Claude Duet.
You can drive it from your terminal, a local web dashboard, or an MCP client such as Claude Code.
Its name, nunchi (눈치), is Korean for quietly reading the room.
nunchi is an independent project, not affiliated with or endorsed by the makers of these assistants.

- **What it does:** Sends tasks to your assistants and logs their replies and progress in a local database on your Mac.
- **What it does not do:** It doesn't build an AI assistant of its own, and it never answers approval prompts, such as those for payments, messages, or calls, on your behalf. You handle those yourself in the assistant's own app.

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

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.0 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

**What this checks and what it doesn't:** The script aborts if the downloaded archive's SHA-256 doesn't match `SHA256SUMS` from the same release. That catches corrupted downloads, not a compromised release where both files were swapped, and it doesn't verify the install script itself. Files fetched with `curl` don't get macOS's quarantine flag, so macOS skips its first-run check. That makes the checksum and the provenance check below worth doing.

To verify that an archive came from this repository's release workflow, download and verify it with the [GitHub CLI](https://cli.github.com) instead of the install script, then unpack it yourself. You need to be logged into GitHub. Downloading through a browser may trigger macOS to block the unsigned binary. On Intel Macs, replace `aarch64` with `x86_64`.

```bash
gh auth login   # first time only
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.0   # replace with the downloaded version
```

Attestation doesn't prove the code is safe. It only proves where and from which commit the binary was built.

**Updating:** 0.3.0 upgrades the history database the first time its daemon starts, and older versions can't open it after that. Let tasks in progress finish, then back it up first:

```bash
(
  home="${NUNCHI_HOME:-$HOME/.nunchi}"
  copy=ledger-before-0.3.0.db
  if ! cd "$home" || [ ! -s ledger.db ]; then echo "backup failed: no ledger.db in $home"
  elif [ "$(sqlite3 ledger.db 'PRAGMA user_version')" -gt 7 ]; then
    echo "backup failed: 0.3.0 has already upgraded this ledger. Keep the backup you made before that"
  elif [ -e "$copy" ]; then echo "backup failed: $copy already exists and was not changed"
  elif : >| "$copy.part" && chmod 600 "$copy.part" &&
    sqlite3 ledger.db ".backup '$copy.part'" &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA integrity_check')" = ok ] &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA user_version')" -le 7 ] &&
    mv "$copy.part" "$copy"; then echo "backup ok"
  else echo "backup failed: no usable copy was made"
  fi
)
```

If it does not print `backup ok`, stop and do not update. It never overwrites an earlier backup. If `ledger-before-0.3.0.db` is already there, keep it: once 0.3.0 has started, it is your only way back. Make a new one only while 0.3.0 has not been started yet: move the earlier file somewhere safe, then run the commands again.

To go back to the version you had, follow the [release checklist](docs/release-checklist.md#예전-버전으로-되돌리기) (Korean). If a step does not go as written, start nothing and follow [giving up](docs/release-checklist.md#그만두기) there. In short:

1. Note which public URLs are open and close them, then stop the daemon and servers (with auto-start, run `nunchi service uninstall`).
2. In your data folder, run `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`. Go on only if it prints `ok` and then `7`, the number of 0.2.0 (0.1.0 has a lower one), and `ls -l` shows the date you expect.
3. Move `ledger.db`, `ledger.db-wal` and `ledger.db-shm` out of the folder, copy the backup to `ledger.db`, install the version you had with `NUNCHI_VERSION`, and start it the way you did before.
4. Check `nunchi --version` and `nunchi ask --wait echo "hello"`, and take the request instructions out of your assistants. Then reopen only the public URLs that were open before, and try one harmless task.

Everything recorded after the backup is lost, and unfinished inbox tasks in it may be handed out again.

Restarting the daemon fails tasks in progress, except those in the official Pickle and Duet inboxes. Then run the install command again. If your installed version is newer than the latest release, the script leaves it alone and tells you. To downgrade anyway, set `NUNCHI_VERSION`. Older versions may not be able to open history written by a newer one. After updating, restart any daemon, server, or MCP client you started in a terminal. If you use launchd auto-start, run `nunchi service install <assistants>` again, naming every assistant that uses an official route, to switch to the new binary.

**Removing:** If you use auto-start, close any public URLs first and run `nunchi service uninstall` (with the same `NUNCHI_HOME` if you set one). Then run:

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

This removes the binary and the `PATH` block the script added. If other files share the install directory, the block stays and the script tells you how to delete it. If you installed to a custom directory, set `NUNCHI_INSTALL_DIR` to it before `sh`. Your config and history (`~/.nunchi`) and Keychain entries remain untouched.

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

Scripts can branch on the exit code. Both `nunchi ask --wait` and `nunchi wait` use the same codes.

| Exit code | Meaning |
|---|---|
| 0 | The task completed |
| 1 | The task failed, or an error occurred (such as the daemon not running) |
| 2 | Invalid command usage |
| 3 | The task didn't finish within `--timeout` (default 60 seconds), including tasks waiting for your reply in an assistant app |

On exit code 1 or 3, the task may already have been accepted. Check `nunchi status <task-id>` (or `nunchi history` if you don't have an id) before sending it again from a script.

### Avoid duplicate tasks
Pass `--idempotency-key` when sending a task so you can retry safely. In MCP `send_task`, the field is `idempotency_key`.

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "hello"
```

- Resending the same key and prompt to the same assistant returns the existing task instead of sending a new one. Failed tasks are returned as-is too, so use a new key if you actually want to run it again. Even if the route is disabled, an existing task is still returned.
- When an existing task is returned, the CLI notes it on stderr and MCP notes it in the response `note`. That means nothing new was sent and you're seeing the current state of the earlier task.
- Reusing a key with a different prompt returns an error and sends nothing.
- A rejected request that was never accepted (for example, on a disabled route) doesn't consume the key. You can reuse it later.
- Keys must be 1 to 128 printable ASCII characters with no spaces. They are scoped per assistant and stored verbatim in the ledger, so don't put passwords or secrets in them.
- Exit codes match a fresh task: with `--wait`, the returned task's state determines the code from the table above; without `--wait`, it exits 0 regardless of state.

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

Long text is truncated from the end: up to 20,000 characters each for a task's prompt, reply, and failure reason, and up to 2,000 characters per `get_history` entry. Truncated text is followed by a `[truncated]` line. To read the full reply or failure reason, run `nunchi status <task-id>` in a terminal; to see the full prompt as well, open the task detail page in the web dashboard. `list_approvals` returns 20 items by default (up to 100), with pending approvals first.

If the daemon takes more than 8 seconds past the requested wait time, the tool call fails with an error. If `send_task` already accepted the task before timing out, it returns the task id with a note not to resend it. If you didn't receive a task id either, retry with the same `idempotency_key`. If you see `restart the daemon` after a rebuild, restart the daemon using the same build.

## Web dashboard
Run this in a terminal while the daemon is up:

```bash
nunchi web
```

It prints a one-time login URL to open in your Mac's browser. The dashboard includes chat, a task list, an approvals inbox, and search. See [web.md](docs/web.md) for details. It follows your browser's language (Korean or English); use `nunchi web --lang ko` or `nunchi web --lang en` to choose.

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

So far this has been tested with local clients in temporary homes, not with a real Pickle or Duet.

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
- Contributing to docs: `README.md` is the source of truth. Carry any change here over to the other four README translations.
