"""Run from the Rust test with the pinned venv. No changes to the installed bridge."""

import importlib.util
import socket
from pathlib import Path

import anyio
import uvicorn
from starlette.responses import Response
from starlette.types import Receive, Scope, Send

spec = importlib.util.spec_from_file_location("serve", Path(__file__).parents[2] / "serve.py")
assert spec and spec.loader
serve = importlib.util.module_from_spec(spec)
spec.loader.exec_module(serve)
serve.REQUEST_SECONDS = 0.35
serve.DRAIN_SECONDS = 3
GET = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n"
LARGE = b"z" * (2 << 20)


async def check() -> None:
    started, queued, release = anyio.Event(), anyio.Event(), anyio.Event()
    stalled, disconnected = anyio.Event(), anyio.Event()

    async def app(scope: Scope, receive: Receive, send: Send) -> None:
        query = scope["query_string"]
        if query == b"stall":
            await send({"type": "http.response.start", "status": 200})
            await send({"type": "http.response.body", "body": LARGE, "more_body": True})
            stalled.set()
            while (await receive())["type"] != "http.disconnect":
                continue
            disconnected.set()
            return
        if query == b"wait":
            started.set()
            await release.wait()
        await Response(LARGE if query == b"large" else b"ok")(scope, receive, send)
        if query == b"large":
            queued.set()

    config = uvicorn.Config(app, http=serve.protocol(), ws="none", lifespan="off",
                            access_log=False, timeout_keep_alive=10)
    server = uvicorn.Server(config)
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        address = listener.getsockname()
        async with anyio.create_task_group() as group:
            group.start_soon(server.serve, [listener])
            async with (
                await anyio.connect_tcp(*address) as slow,
                await anyio.connect_tcp(*address) as long,
                await anyio.connect_tcp(*address) as unread,
            ):
                await unread.send(GET.replace(b"health", b"health?stall"))
                await stalled.wait()
                await long.send(GET.replace(b"health", b"health?wait"))
                await started.wait()
                await slow.send(GET + GET.replace(b"health", b"health?large"))
                await queued.wait()
                # A second request on a separate keep-alive connection is our clock.
                async with await anyio.connect_tcp(*address) as second:
                    await second.send(GET)
                    await reply(second, b"ok")
                    await second.send(b"GET /health HTTP/1.1\r\n")
                    with anyio.fail_after(2):
                        async for chunk in second:
                            raise AssertionError(chunk)
                release.set()
                await reply(long, b"ok")
                data = b"".join([chunk async for chunk in slow])
                assert data.count(b"HTTP/1.1 200") == 2 and data.endswith(LARGE), len(data)
                with anyio.fail_after(5):
                    await disconnected.wait()
            server.should_exit = True


async def reply(stream: anyio.abc.SocketStream, body: bytes) -> None:
    data = bytearray()
    while not data.endswith(body):
        data.extend(await stream.receive())
    assert data.startswith(b"HTTP/1.1 200")


async def main() -> None:
    with anyio.fail_after(12):
        await check()


anyio.run(main)
