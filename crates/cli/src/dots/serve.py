"""Embedded launcher for nunchi dots serve (invoked with the venv's python -I)."""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import inspect
import logging
import os
import signal
import socket
import sqlite3
import stat
import sys
import time
import traceback
from collections.abc import Callable
from contextlib import closing, suppress
from datetime import UTC, datetime
from io import TextIOWrapper
from logging.handlers import RotatingFileHandler
from pathlib import Path
from types import FrameType
from typing import TYPE_CHECKING, Final, TypeVar

if TYPE_CHECKING:
    from asyncio import TimerHandle, Transport
    from dots_bridge.store import Store
    from starlette.types import Receive, Scope, Send
    from uvicorn.protocols.http.h11_impl import H11Protocol

TCP_LIMIT: Final = 64
REQUEST_SECONDS: Final = 15
DRAIN_SECONDS: Final = 60
DAY: Final = 86400
PUBLIC: Final = frozenset({".well-known", "authorize", "token", "revoke", "consent", "mcp"})

MAX_LOG_BYTES = 5 << 20
MAX_LINE = 16 << 10
TCPS_LISTEN = 1  # <netinet/tcp_fsm.h>
logger = logging.getLogger("nunchi")


class Refusal(SystemExit):
    """This script's own reason not to serve; the text is safe to log."""


class PrivateLog(RotatingFileHandler):
    """The log file nunchi itself writes to before it becomes this process, so never at once."""

    def __init__(self, path: Path) -> None:
        super().__init__(path, maxBytes=MAX_LOG_BYTES, backupCount=1)

    def _open(self) -> TextIOWrapper:
        fd = os.open(self.baseFilename, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        return open(fd, "a", encoding="ascii")

    def format(self, record: logging.LogRecord) -> str:
        """One ASCII line. Text from other libraries may hold keys or URLs, so only say where."""
        library = record.name.partition(".")[0]
        error = record.exc_info[1] if record.exc_info else None
        if library == "uvicorn":
            # It also logs tracebacks it gets as text, while their exception is being handled.
            error = error or sys.exc_info()[1]
        # dots_bridge logs only its fixed error codes and the names of exception types.
        if library in {"nunchi", "dots_bridge"} or (library == "uvicorn" and error is None):
            text = record.getMessage()
        else:
            text = f"{record.module}:{record.lineno}"
        if error:
            text += f" [{outline(error)}]"
        time = datetime.fromtimestamp(record.created, UTC).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
        line = f"{time} {record.levelname:>5} {record.name}: {text}"
        return line.encode("unicode_escape").decode("ascii")[:MAX_LINE]


def outline(error: BaseException) -> str:
    """The types and code locations of an exception and its causes, without their messages."""
    pending, seen, parts = [error], set(), []
    while pending:
        error = pending.pop()
        if id(error) in seen:  # Causes can form a cycle.
            continue
        seen.add(id(error))
        frames = reversed(traceback.extract_tb(error.__traceback__))
        parts.append(
            type(error).__name__
            + "".join(f" < {Path(frame.filename).name}:{frame.lineno}" for frame in frames)
        )
        if cause := error.__cause__ or error.__context__:
            pending.append(cause)
        if isinstance(error, BaseExceptionGroup):
            pending.extend(reversed(error.exceptions))
    return "; ".join(parts)


def check_lock(fd: int, path: Path) -> None:
    """Accept only the lock nunchi took before it read the keys. Never open the file instead."""
    try:
        ours = os.path.samestat(os.fstat(fd), path.lstat())
    except OSError:
        ours = False
    if not ours:
        raise Refusal("the inherited lock is not this home's bridge.lock")
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise Refusal("dots-bridge is already running for this home") from None


def adopt(fd: int, port: int) -> socket.socket:
    """Take over the socket launchd listens on. Never bind one instead."""
    tcp = socket.socket(fileno=fd)
    if (tcp.family, tcp.type) != (socket.AF_INET, socket.SOCK_STREAM) or (
        tcp.getsockname() != ("127.0.0.1", port)
    ):
        raise Refusal(f"launchd's socket is not TCP on 127.0.0.1:{port}")
    # macOS has no SO_ACCEPTCONN; tcpi_state is the first byte of tcp_connection_info.
    if tcp.getsockopt(socket.IPPROTO_TCP, socket.TCP_CONNECTION_INFO, 1)[0] != TCPS_LISTEN:
        raise Refusal("launchd's socket is not listening")
    return tcp


def listen(port: int) -> socket.socket:
    tcp = socket.socket()
    tcp.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    tcp.bind(("127.0.0.1", port))
    tcp.listen()
    return tcp


def clear_stale(path: Path) -> None:
    """Never replace a live endpoint, a symlink, or another user's socket."""
    parent = path.parent.stat()
    if parent.st_uid != os.getuid() or stat.S_IMODE(parent.st_mode) != 0o700:
        raise Refusal("bridge socket requires a private 0700 directory")
    try:
        previous = path.lstat()
    except FileNotFoundError:
        return
    if not stat.S_ISSOCK(previous.st_mode) or previous.st_uid != os.getuid():
        raise Refusal("refusing to replace an untrusted bridge socket path")
    with socket.socket(socket.AF_UNIX) as probe:
        probe.settimeout(1)
        try:
            probe.connect(os.fspath(path))
        except ConnectionRefusedError:
            if os.path.samestat(previous, path.lstat()):
                path.unlink()
                return
    raise Refusal("bridge socket is already in use")


def terminate(signum: int, _frame: FrameType | None) -> None:
    """Let finally run even when uvicorn re-raises SIGTERM after shutdown."""
    raise SystemExit(128 + signum)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--socket", required=True, type=Path)
    parser.add_argument("--lock", required=True, type=int, metavar="FD")
    parser.add_argument("--launchd", nargs=2, metavar=("FD", "LOG"))
    args = parser.parse_args()
    if args.launchd is None:
        serve(args.config, args.socket, args.lock, None)
        return
    fd, log = args.launchd
    logging.getLogger().addHandler(PrivateLog(Path(log)))
    try:
        serve(args.config, args.socket, args.lock, int(fd))
    except SystemExit as stop:
        # Numbers are signals, and failures uvicorn has logged.
        if isinstance(stop, Refusal):
            logger.error(stop.code)
        elif not isinstance(stop.code, int | None):
            logger.error("a library stopped the bridge", exc_info=True)
        raise
    except BaseException:  # noqa: BROAD_EXCEPT_OK
        logger.error("the bridge could not start or stop", exc_info=True)
        raise


def protocol() -> type[H11Protocol]:
    """One TCP budget per server. Unix connections never acquire a slot."""
    import h11
    from starlette.responses import Response
    from uvicorn.protocols.http.h11_impl import H11Protocol

    admitted: set[H11Protocol] = set()

    class BridgeProtocol(H11Protocol):
        timer: TimerHandle | None = None
        drain: TimerHandle | None = None

        def connection_made(self, transport: Transport) -> None:
            super().connection_made(transport)
            if transport.get_extra_info("socket").family == socket.AF_UNIX:
                return
            if len(admitted) >= TCP_LIMIT:
                transport.abort()
                return
            admitted.add(self)
            self.app = self.public
            # Resume writing only after the whole backlog has drained.
            transport.set_write_buffer_limits(high=0)
            self.timer = self.loop.call_later(REQUEST_SECONDS, transport.close)

        def pause_writing(self) -> None:
            super().pause_writing()
            if self in admitted:
                self.drain = self.loop.call_later(DRAIN_SECONDS, self.transport.abort)

        def resume_writing(self) -> None:
            if self.drain is not None:
                self.drain.cancel()
                self.drain = None
            super().resume_writing()

        async def public(self, scope: Scope, receive: Receive, send: Send) -> None:
            path = scope["path"]
            if path != "/health" and (
                not path.startswith("/") or path.split("/", 2)[1] not in PUBLIC
            ):
                await Response(status_code=404)(scope, receive, send)
                return
            await self.config.loaded_app(scope, receive, send)

        def handle_events(self) -> None:
            super().handle_events()
            if self not in admitted:
                return
            # The parser also enters IDLE for the next keep-alive or pipelined request.
            if self.conn.their_state in (h11.IDLE, h11.SEND_BODY):
                if self.timer is None:
                    self.timer = self.loop.call_later(REQUEST_SECONDS, self.transport.close)
            elif self.timer is not None:
                self.timer.cancel()
                self.timer = None

        def connection_lost(self, exc: Exception | None) -> None:
            admitted.discard(self)
            if self.timer is not None:
                self.timer.cancel()
            if self.drain is not None:
                self.drain.cancel()
            super().connection_lost(exc)

    return BridgeProtocol


T = TypeVar("T")
STORE_EXECUTE_SHA256: Final = "705e6ed6312b252fffbf95cfa8bcb03ef77113538b8a5a3aed96298af566bd78"


def protect_store(store: Store) -> None:
    """Keep SQLite's process locks intact. Only adapt the tested Store on this app."""
    from dots_bridge.errors import BridgeError

    refusal = "unexpected dots-bridge Store._execute; rebuild the venv (docs/providers/dots.md section 3)"
    try:
        source = inspect.getsource(store._execute)
    except (AttributeError, OSError, TypeError):
        raise Refusal(refusal) from None
    if hashlib.sha256(source.encode()).hexdigest() != STORE_EXECUTE_SHA256:
        raise Refusal(refusal)

    # PersonalOAuth creates the private file synchronously in create_app, before workers.
    # Never recreate a missing database or close a second descriptor under SQLite.
    def execute(operation: Callable[[sqlite3.Connection], T]) -> T:
        if store.path.is_symlink():
            raise BridgeError("storage_error", "Database must not be a symbolic link.", 500)
        uri = store.path.as_uri() + "?mode=rw"
        with closing(sqlite3.connect(uri, uri=True, timeout=10)) as connection:
            connection.row_factory = sqlite3.Row
            connection.execute("PRAGMA busy_timeout=10000")
            with connection:
                return operation(connection)

    store._execute = execute


def serve(config: Path, path: Path, lock_fd: int, launchd_fd: int | None) -> None:
    # Before the imports: no process a dependency starts may inherit these.
    os.set_inheritable(lock_fd, False)
    if launchd_fd is not None:
        os.set_inheritable(launchd_fd, False)
    # Left open, and so locked, until this process exits.
    check_lock(lock_fd, path.parent / "bridge.lock")

    # Imported here so that a broken installation reaches the log.
    import uvicorn
    from dots_bridge import Settings, create_app

    settings = Settings.from_file(config)
    app = create_app(settings)
    protect_store(app.state.bridge.store)

    async def prune() -> None:
        """Uvicorn calls this on its first tick after startup, then once a day."""
        from dots_bridge.errors import BridgeError

        try:
            await app.state.bridge.store.prune(time.time() - 30 * DAY)
        except BridgeError:
            logger.warning("could not prune old bridge messages", exc_info=True)

    options = {}
    if launchd_fd is not None:
        # fastmcp keeps its records from the root logger.
        fastmcp = logging.getLogger("fastmcp")
        fastmcp.propagate = True
        fastmcp.setLevel(logging.WARNING)
        options = {
            "log_config": None,
            # An open MCP stream must not outlast launchd's ExitTimeOut of 40 seconds.
            "timeout_graceful_shutdown": 30,
        }
    server = uvicorn.Server(
        # Bound the event loop's accept batch before connection_made runs.
        uvicorn.Config(
            app, http=protocol(), ws="none", backlog=TCP_LIMIT,
            callback_notify=prune, timeout_notify=DAY,
            workers=1, access_log=False, log_level="info", **options,
        )
    )
    signal.signal(signal.SIGTERM, terminate)
    with (
        listen(settings.port) if launchd_fd is None else adopt(launchd_fd, settings.port)
    ) as tcp, socket.socket(socket.AF_UNIX) as unix:
        clear_stale(path)
        mask = os.umask(0o177)
        try:
            unix.bind(os.fspath(path))
        finally:
            os.umask(mask)
        bound = path.lstat()
        try:
            path.chmod(0o600)
            unix.listen()
            server.run(sockets=[tcp, unix])
        finally:
            with suppress(FileNotFoundError):
                if os.path.samestat(bound, path.lstat()):
                    path.unlink()


if __name__ == "__main__":
    main()
