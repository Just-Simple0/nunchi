# Exit codes, retries and MCP limits

English | [한국어](usage.ko.md) | [简体中文](usage.zh-CN.md) | [日本語](usage.ja.md) | [Español](usage.es.md)

## Exit codes

Scripts can branch on the exit code. Both `nunchi ask --wait` and `nunchi wait` use the same codes.

| Exit code | Meaning |
|---|---|
| 0 | The task completed |
| 1 | The task failed, or an error occurred (such as the daemon not running) |
| 2 | Invalid command usage |
| 3 | The task didn't finish within `--timeout` (default 60 seconds), including tasks waiting for your reply in an assistant app |

On exit code 1 or 3, the task may already have been accepted. Check `nunchi status <task-id>` (or `nunchi history` if you don't have an id) before sending it again from a script.

## Avoid duplicate tasks
Pass `--idempotency-key` when sending a task so you can retry safely. In MCP `send_task`, the field is `idempotency_key`.

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "hello"
```

- Resending the same key and prompt to the same assistant returns the existing task instead of sending a new one. Failed tasks are returned as-is too, so use a new key if you actually want to run it again. Even if the route is disabled, an existing task is still returned.
- When an existing task is returned, the CLI notes it on stderr and MCP notes it in the response `note`. That means nothing new was sent and you're seeing the current state of the earlier task.
- If the ledger can't confirm a commit, the task may already exist. Check `nunchi history` (MCP: `get_history`) first. If you used a key, retry with the same key and prompt. If the task failed as `not sent`, use a new key to send it.
- If the daemon stopped first (`the daemon stopped before the agent finished; not re-sent`), the assistant may already have received the task, so check with them before resending with a new key.
- Reusing a key with a different prompt returns an error and sends nothing.
- A rejected request that was never accepted (for example, on a disabled route) doesn't consume the key. You can reuse it later.
- Keys must be 1 to 128 printable ASCII characters with no spaces. They are scoped per assistant and stored verbatim in the ledger, so don't put passwords or secrets in them.
- Exit codes match a fresh task: with `--wait`, the returned task's state determines the code from the table above; without `--wait`, it exits 0 regardless of state.

## Limits and timeouts over MCP

Long text is truncated from the end: up to 20,000 characters each for a task's prompt, reply, and failure reason, and up to 2,000 characters per `get_history` entry. Truncated text is followed by a `[truncated]` line. To read the full reply or failure reason, run `nunchi status <task-id>` in a terminal; to see the full prompt as well, open the task detail page in the web dashboard. `list_approvals` returns 20 items by default (up to 100), with pending approvals first. `nunchi approvals` and `nunchi history` don't show approval details either; see them in the agent's app or `nunchi web`.

If the daemon takes more than 8 seconds past the requested wait time, the tool call fails with an error. If `send_task` already accepted the task before timing out, it returns the task id with a note not to resend it. Without an id, check `get_history` first and follow the retry steps above. If you see `restart the daemon` after a rebuild, restart the daemon using the same build.
