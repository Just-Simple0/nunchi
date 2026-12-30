# Contributing to nunchi

Bug reports, fixes and documentation are welcome, in English or Korean.

## Before you start

- For anything larger than a small fix, open an issue first so we can agree on the approach.
- Never put tokens, cookies, account details or private conversations in an issue, a pull request, a log or a test fixture.
- Found a security problem? Follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## Set up

You need a Mac and Rust 1.89 or later.

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --workspace --locked
```

Try changes in a temporary home so your real history and settings stay untouched. The built-in `echo` assistant needs no account.

```bash
export PATH="$PWD/target/debug:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon
```

Leave it running and use a second terminal for other commands, with `PATH` and `NUNCHI_HOME` set to the same values.

## Check your change

CI runs these on every pull request. Run them locally first.

```bash
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo build --workspace --locked
cargo test --workspace --locked
```

If you change `install.sh`, also run `scripts/test-install.sh`.

## Ground rules for code

- Assistant replies are untrusted data. Never execute them or treat them as instructions.
- Payments, messages, calls and other approvals are answered by a person in the assistant's own app. Don't add a way to answer them from nunchi.
- Assistant-specific code belongs in `crates/providers`. The core, CLI, MCP and web crates don't branch on an assistant's name.
- An unsupported feature returns an explicit error. It never silently does nothing.
- Secrets go in the macOS Keychain, never in the ledger or logs.

The direction and milestones are in [docs/plan.md](docs/plan.md) (Korean).

## Documentation

The English files are the source of truth: `README.md`, `docs/install.md` and `docs/usage.md`. Each has Korean, Japanese, Simplified Chinese and Spanish versions (`.ko`, `.ja`, `.zh-CN`, `.es`). Carry a change over to all of them, or say in the pull request which ones you couldn't update.

## Pull requests

- Keep one concern per pull request.
- Title it `type(scope): summary`, where type is one of `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `ci` or `chore`.
- List the commands you ran, their results and anything you couldn't verify.

Contributions are licensed under the project's [MIT license](LICENSE). If you bring in code from elsewhere, record its source and notice in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
