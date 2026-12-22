"""Embedded launcher for nunchi dots serve (invoked with the venv's python -I)."""

from __future__ import annotations

import argparse
import fcntl
import os
import signal
import socket
import stat
from contextlib import suppress
from pathlib import Path
from types import FrameType

import uvicorn
from dots_bridge import Settings, create_app


def clear_stale(path: Path) -> None:
    """Never replace a live endpoint, a symlink, or another user's socket."""
    parent = path.parent.stat()
    if parent.st_uid != os.getuid() or stat.S_IMODE(parent.st_mode) != 0o700:
        raise PermissionError("bridge socket requires a private 0700 directory")
    try:
        previous = path.lstat()
    except FileNotFoundError:
        return
    if not stat.S_ISSOCK(previous.st_mode) or previous.st_uid != os.getuid():
        raise FileExistsError("refusing to replace an untrusted bridge socket path")
    with socket.socket(socket.AF_UNIX) as probe:
        probe.settimeout(1)
        try:
            probe.connect(os.fspath(path))
        except ConnectionRefusedError:
            if os.path.samestat(previous, path.lstat()):
                path.unlink()
                return
    raise FileExistsError("bridge socket is already in use")


def terminate(signum: int, _frame: FrameType | None) -> None:
    """Let finally run even when uvicorn re-raises SIGTERM after shutdown."""
    raise SystemExit(128 + signum)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--socket", required=True, type=Path)
    args = parser.parse_args()
    path: Path = args.socket
    lock_path = path.parent / "bridge.lock"
    lock_fd = os.open(
        lock_path,
        os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC,
        0o600,
    )
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(lock_fd)
        raise SystemExit("dots-bridge is already running for this home") from None
    try:
        settings = Settings.from_file(args.config)
        app = create_app(settings)
        server = uvicorn.Server(uvicorn.Config(app, workers=1, access_log=False, log_level="info"))
        signal.signal(signal.SIGTERM, terminate)
        with socket.socket() as tcp, socket.socket(socket.AF_UNIX) as unix:
            tcp.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            tcp.bind(("127.0.0.1", settings.port))
            tcp.listen()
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
    finally:
        os.close(lock_fd)


if __name__ == "__main__":
    main()
