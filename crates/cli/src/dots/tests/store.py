"""Run from storage.rs with the pinned bridge inside the launcher sandbox."""

import os
import runpy
import sqlite3
from contextlib import closing
from pathlib import Path

import anyio
from dots_bridge.errors import BridgeError
from dots_bridge.store import Store


class Aborted(Exception):
    """An operation failed after it wrote a row."""


def rows(path: Path) -> list[tuple[int]]:
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute("SELECT value FROM sample ORDER BY value").fetchall()


async def transactions(store: Store) -> None:
    await store.run(lambda db: db.execute("INSERT INTO sample VALUES (1)"))
    assert rows(store.path) == [(1,)], "commit"
    error = Aborted()

    def abort(db: sqlite3.Connection) -> None:
        db.execute("INSERT INTO sample VALUES (2)")
        raise error

    try:
        await store.run(abort)
    except Aborted as caught:
        assert caught is error, "operation exception replaced"
    else:
        raise AssertionError("operation exception swallowed")
    assert rows(store.path) == [(1,)], "rollback"


async def failure(store: Store, query: str) -> tuple[str, str, int, int]:
    try:
        await store.run(lambda db: db.execute(query))
    except BridgeError as error:
        return error.code, error.message, error.status_code, error.rpc_code
    raise AssertionError(f"unexpected success: {store.path.name} {query}")


async def compare() -> None:
    protect = runpy.run_path(str(Path(__file__).parents[1] / "serve.py"))["protect_store"]
    data = Path.home() / "data"
    key = os.environ["DOTS_BRIDGE_STORAGE_KEY"]
    original = Store(data / "original.db", key)
    protected = Store(data / "protected.db", key)
    protect(protected)
    for store in (original, protected):
        with closing(sqlite3.connect(store.path)) as db:
            db.execute("CREATE TABLE sample(value INTEGER)")
        await transactions(store)

    sql_error = await failure(original, "SELECT * FROM absent")
    assert await failure(protected, "SELECT * FROM absent") == sql_error
    for store in (original, protected):
        target = store.path.with_suffix(".target")
        store.path.rename(target)
        store.path.symlink_to(target)
    link_error = await failure(original, "SELECT 1")
    assert link_error != sql_error
    assert await failure(protected, "SELECT 1") == link_error
    protected.path.rename(data / "moved-link")
    assert await failure(protected, "SELECT 1") == sql_error
    assert not protected.path.exists(), "missing database recreated"


anyio.run(compare)
