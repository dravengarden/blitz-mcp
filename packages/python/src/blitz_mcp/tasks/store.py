"""Atomic async task stores, including an on-disk SQLite implementation."""

from __future__ import annotations

import sqlite3
from collections.abc import Callable
from contextlib import closing
from pathlib import Path
from typing import Protocol, cast

import anyio

from blitz_mcp.mrtr import wall_ms
from blitz_mcp.protocol import PolicyError, TaskId, compact_json, loads, wire

from .state import TERMINAL, TaskRecord

type TaskMutation = Callable[[TaskRecord], TaskRecord]


class TaskStore(Protocol):
    """All changes must be atomic, including the read and transition."""

    async def create(self, record: TaskRecord) -> None: ...

    async def get(self, principal: str, task_id: TaskId) -> TaskRecord: ...

    async def mutate(self, principal: str, task_id: TaskId, change: TaskMutation) -> TaskRecord: ...


def _checked_change(record: TaskRecord, change: TaskMutation) -> TaskRecord:
    # Revalidation catches invalid model_copy(update=...) and mutable nested fields.
    new = TaskRecord.model_validate(wire(change(record.model_copy(deep=True)), exclude_none=False))
    if (
        new.principal != record.principal
        or new.task.task_id != record.task.task_id
        or new.task.ttl_ms != record.task.ttl_ms
        or new.task.created_at != record.task.created_at
        or (record.cancel_requested and not new.cancel_requested)
        or (record.task.status in TERMINAL and new != record)
    ):
        raise PolicyError("invalid_transition")
    return new


class MemoryTaskStore:
    def __init__(self, *, max_tasks: int = 4096, clock: Callable[[], int] = wall_ms) -> None:
        if max_tasks <= 0:
            raise ValueError("Task capacity must be positive")
        self._max_tasks = max_tasks
        self._clock = clock
        self._records: dict[TaskId, TaskRecord] = {}
        self._lock = anyio.Lock()

    def _expire(self) -> None:
        now = self._clock()
        for task_id in [key for key, record in self._records.items() if record.task.expired(now)]:
            del self._records[task_id]

    def _find(self, principal: str, task_id: TaskId) -> TaskRecord:
        record = self._records.get(task_id)
        if record is None or record.principal != principal or record.task.expired(self._clock()):
            raise PolicyError("not_found")
        return record

    async def create(self, record: TaskRecord) -> None:
        async with self._lock:
            self._expire()
            if len(self._records) >= self._max_tasks:
                raise PolicyError("task_capacity")
            if record.task.task_id in self._records:
                raise PolicyError("duplicate_task")
            self._records[record.task.task_id] = record.model_copy(deep=True)

    async def get(self, principal: str, task_id: TaskId) -> TaskRecord:
        async with self._lock:
            return self._find(principal, task_id).model_copy(deep=True)

    async def mutate(self, principal: str, task_id: TaskId, change: TaskMutation) -> TaskRecord:
        async with self._lock:
            record = _checked_change(self._find(principal, task_id), change)
            self._records[task_id] = record.model_copy(deep=True)
            return record


class SQLiteTaskStore:
    """Persistent tasks. One short BEGIN IMMEDIATE transaction per mutation.

    Connections live in the worker thread that owns the SQLite transaction.
    Multiple store instances/processes may use the same file safely.
    """

    def __init__(self, path: Path, *, clock: Callable[[], int] = wall_ms) -> None:
        if str(path) == ":memory:":
            raise ValueError("Use MemoryTaskStore for in-memory storage")
        self._path = path
        self._clock = clock

    def _connect(self) -> sqlite3.Connection:
        conn = sqlite3.connect(self._path, timeout=15, isolation_level=None)
        try:
            conn.execute(
                "CREATE TABLE IF NOT EXISTS blitz_tasks "
                "(task_id TEXT PRIMARY KEY, principal TEXT NOT NULL, payload BLOB NOT NULL)"
            )
        except BaseException:
            conn.close()
            raise
        return conn

    @staticmethod
    def _pack(record: TaskRecord) -> bytes:
        return compact_json(wire(record, exclude_none=False))

    def _get(self, conn: sqlite3.Connection, principal: str, task_id: TaskId) -> TaskRecord:
        row: object = conn.execute(
            "SELECT payload FROM blitz_tasks WHERE task_id = ? AND principal = ?",
            (task_id, principal),
        ).fetchone()
        if row is None:
            raise PolicyError("not_found")
        # sqlite3's cursor result is untyped at the driver boundary.
        if not isinstance(row, tuple):
            raise PolicyError("invalid_task_record")
        columns = cast("tuple[object, ...]", row)
        if len(columns) != 1:
            raise PolicyError("invalid_task_record")
        payload = columns[0]
        if not isinstance(payload, bytes):
            raise PolicyError("invalid_task_record")
        record = TaskRecord.model_validate(loads(payload))
        if (
            record.task.task_id != task_id
            or record.principal != principal
            or record.task.expired(self._clock())
        ):
            raise PolicyError("not_found")
        return record

    def _create(self, record: TaskRecord) -> None:
        with closing(self._connect()) as conn:
            try:
                conn.execute("BEGIN IMMEDIATE")
                conn.execute(
                    "INSERT INTO blitz_tasks(task_id, principal, payload) VALUES (?, ?, ?)",
                    (record.task.task_id, record.principal, self._pack(record)),
                )
                conn.commit()
            except sqlite3.IntegrityError as exc:
                conn.rollback()
                raise PolicyError("duplicate_task") from exc
            except BaseException:
                conn.rollback()
                raise

    async def create(self, record: TaskRecord) -> None:
        await anyio.to_thread.run_sync(self._create, record.model_copy(deep=True))

    def _read(self, principal: str, task_id: TaskId) -> TaskRecord:
        with closing(self._connect()) as conn:
            return self._get(conn, principal, task_id)

    async def get(self, principal: str, task_id: TaskId) -> TaskRecord:
        return await anyio.to_thread.run_sync(self._read, principal, task_id)

    def _mutate(self, principal: str, task_id: TaskId, change: TaskMutation) -> TaskRecord:
        with closing(self._connect()) as conn:
            try:
                conn.execute("BEGIN IMMEDIATE")
                record = _checked_change(self._get(conn, principal, task_id), change)
                conn.execute(
                    "UPDATE blitz_tasks SET payload = ? WHERE task_id = ? AND principal = ?",
                    (self._pack(record), task_id, principal),
                )
                conn.commit()
                return record
            except BaseException:
                conn.rollback()
                raise

    async def mutate(self, principal: str, task_id: TaskId, change: TaskMutation) -> TaskRecord:
        return await anyio.to_thread.run_sync(self._mutate, principal, task_id, change)
