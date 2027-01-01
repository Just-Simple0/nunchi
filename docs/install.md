# Installing, updating and removing

English | [한국어](install.ko.md) | [简体中文](install.zh-CN.md) | [日本語](install.ja.md) | [Español](install.es.md)

The basic install command is in the [README](../README.md#install).

## Options

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.3 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

## What this checks and what it doesn't

The script aborts if the downloaded archive's SHA-256 doesn't match `SHA256SUMS` from the same release. That catches corrupted downloads, not a compromised release where both files were swapped, and it doesn't verify the install script itself. Files fetched with `curl` don't get macOS's quarantine flag, so macOS skips its first-run check. That makes the checksum and the provenance check below worth doing.

To verify that an archive came from this repository's release workflow, download and verify it with the [GitHub CLI](https://cli.github.com) instead of the install script, then unpack it yourself. You need to be logged into GitHub, so run `gh auth login` once if you haven't. In the last line, replace `v0.3.3` with the version you downloaded. Downloading through a browser may trigger macOS to block the unsigned binary. On Intel Macs, replace `aarch64` with `x86_64`.

```bash
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.3
```

Attestation doesn't prove the code is safe. It only proves where and from which commit the binary was built.

## Updating

Check which version you have with `nunchi --version` and follow that part. Both end with "Installing the new version".

### Coming from 0.2.0 or older

0.3.0 and newer upgrade the history database the first time their daemon starts, and versions older than 0.3.0 can't open it after that. Let tasks in progress finish, then back it up first:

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

If it does not print `backup ok`, stop and do not update. It never overwrites an earlier backup. If `ledger-before-0.3.0.db` is already there, keep it: once 0.3.0 or newer has started, it is your only way back. Make a new one only while 0.3.0 or newer has not been started yet: move the earlier file somewhere safe, then run the commands again.

To go back to the version you had, follow the [release checklist](release-checklist.md#예전-버전으로-되돌리기) (Korean). If a step does not go as written, start nothing and follow [giving up](release-checklist.md#그만두기) there. In short:

1. Note which public URLs are open and close them, then stop the daemon and servers (with auto-start, run `nunchi service uninstall`).
2. In your data folder, run `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`. Go on only if it prints `ok` and then `7`, the number of 0.2.0 (0.1.0 has a lower one), and `ls -l` shows the date you expect.
3. Move `ledger.db`, `ledger.db-wal` and `ledger.db-shm` out of the folder, copy the backup to `ledger.db`, install the version you had with `NUNCHI_VERSION`, and start it the way you did before.
4. Check `nunchi --version` and `nunchi ask --wait echo "hello"`, and take the request instructions out of your assistants. Then reopen only the public URLs that were open before, and try one harmless task.

Everything recorded after the backup is lost, and unfinished inbox tasks in it may be handed out again.

### Coming from 0.3.0 or 0.3.1

Your history is already in the format 0.3.3 uses (ledger schema 8), so no backup is required. Don't run the backup command above: it refuses this ledger by design. Go straight to installing the new version.

To go back, install the version you had again and restart the same way as after an update. The command below is for 0.3.1; if you had 0.3.0, write that instead. Leave the ledger where it is. If you installed to a custom directory, set `NUNCHI_INSTALL_DIR` to it here too.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.1 sh
```

### Installing the new version

**If you use the official Dots route and come from 0.3.1 or older,** rebuild the bridge's Python environment once. After running the install command, do steps 1 to 3 of "이미 있는 가상환경 다시 만들기" in [section 3 of dots.md](providers/dots.md) (Korean), restart as described below, and then finish with the rest of step 4 and step 5. The restart replaces the start in step 4, so don't start the bridge twice. If you restart first, nunchi may refuse to start the bridge because it has versions we haven't tested. It tells you so.

Run the install command again. Restarting the daemon fails tasks in progress, except those in the official Pickle and Duet inboxes, so let them finish first. If your installed version is newer than the latest release, the script leaves it alone and tells you. To downgrade anyway, set `NUNCHI_VERSION`. Older versions may not be able to open history written by a newer one. After updating, restart any daemon, server, or MCP client you started in a terminal. If you use launchd auto-start, run `nunchi service install <assistants>` again, naming every assistant that uses an official route, to switch to the new binary.

## Removing

If you use auto-start, close any public URLs first and run `nunchi service uninstall` (with the same `NUNCHI_HOME` if you set one). Then run:

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

This removes the binary and the `PATH` block the script added. If other files share the install directory, the block stays and the script tells you how to delete it. If you installed to a custom directory, set `NUNCHI_INSTALL_DIR` to it before `sh`. Your config and history (`~/.nunchi`) and Keychain entries remain untouched.
