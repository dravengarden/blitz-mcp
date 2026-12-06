"""Task creation, worker transitions and negotiated tasks/* request handlers."""

from __future__ import annotations

import uuid
from collections.abc import Callable

from blitz_mcp.mrtr import InputRequest, validate_responses, wall_ms
from blitz_mcp.protocol import (
    TASKS,
    JsonObject,
    PolicyError,
    Registrar,
    RequestContext,
    TaskId,
    complete,
    object_value,
    string,
)

from .state import Task, TaskError, TaskEvent, TaskRecord, creation_result, timestamp, timestamp_ms
from .store import TaskStore


class TaskManager:
    """Worker and RPC facade. A task is persisted before its id is returned."""

    def __init__(self, store: TaskStore, *, clock: Callable[[], int] = wall_ms) -> None:
        self.store = store
        self._clock = clock

    async def create(
        self,
        ctx: RequestContext,
        *,
        ttl_ms: int | None = 60_000,
        poll_interval_ms: int = 1000,
        task_id: TaskId | None = None,
    ) -> JsonObject:
        ctx.require(TASKS)
        if ttl_ms is not None and ttl_ms <= 0:
            raise ValueError("A new task must have a positive TTL or no expiration")
        now = timestamp(self._clock())
        task = Task(
            task_id=task_id or TaskId(uuid.uuid4().hex),
            status="working",
            created_at=now,
            last_updated_at=now,
            ttl_ms=ttl_ms,
            poll_interval_ms=poll_interval_ms,
        )
        await self.store.create(TaskRecord(principal=ctx.principal, task=task))
        return creation_result(task, negotiated=True, recorded=True)

    async def get(self, principal: str, task_id: TaskId) -> TaskRecord:
        return await self.store.get(principal, task_id)

    async def transition(
        self,
        principal: str,
        task_id: TaskId,
        event: TaskEvent,
        *,
        requests: dict[str, InputRequest] | None = None,
        responses: dict[str, JsonObject] | None = None,
        result: JsonObject | None = None,
        error: TaskError | None = None,
    ) -> TaskRecord:
        def mutate(record: TaskRecord) -> TaskRecord:
            previous = record.task
            state = record.state.transition(
                event,
                pending=frozenset(previous.input_requests or ()),
                responses=frozenset(responses or ()),
            )
            if event == "tasks/get":
                return record
            if event == "tasks/update":
                validate_responses(previous.input_requests or {}, responses or {})
            if event == "request_input" and not requests:
                raise PolicyError("invalid_input_request")
            if event == "complete" and result is None:
                raise PolicyError("missing_task_result")
            if event == "fail" and error is None:
                raise PolicyError("missing_task_error")
            task = Task(
                task_id=previous.task_id,
                status=state.status,
                created_at=previous.created_at,
                last_updated_at=timestamp(
                    max(self._clock(), timestamp_ms(previous.last_updated_at))
                ),
                ttl_ms=previous.ttl_ms,
                poll_interval_ms=previous.poll_interval_ms,
                status_message=previous.status_message,
                input_requests=(requests if event == "request_input" else previous.input_requests)
                if state.status == "input_required"
                else None,
                result=result if state.status == "completed" else None,
                error=error if state.status == "failed" else None,
            )
            return TaskRecord(
                principal=record.principal,
                task=task,
                cancel_requested=state.cancel_requested,
                input_responses=responses
                if responses is not None and event == "tasks/update"
                else record.input_responses,
            )

        return await self.store.mutate(principal, task_id, mutate)

    def register(self, server: Registrar) -> None:
        server.advertise(TASKS)

        async def get(ctx: RequestContext, params: JsonObject) -> JsonObject:
            record = await self.get(ctx.principal, TaskId(string(params.get("taskId"))))
            return {"resultType": "complete", **record.task.to_wire()}

        async def cancel(ctx: RequestContext, params: JsonObject) -> JsonObject:
            await self.transition(
                ctx.principal, TaskId(string(params.get("taskId"))), "tasks/cancel"
            )
            return complete()

        async def update(ctx: RequestContext, params: JsonObject) -> JsonObject:
            responses = {
                key: object_value(value)
                for key, value in object_value(params.get("inputResponses")).items()
            }
            await self.transition(
                ctx.principal,
                TaskId(string(params.get("taskId"))),
                "tasks/update",
                responses=responses,
            )
            return complete()

        server.add_method("tasks/get", get, extension=TASKS)
        server.add_method("tasks/cancel", cancel, extension=TASKS)
        server.add_method("tasks/update", update, extension=TASKS)
