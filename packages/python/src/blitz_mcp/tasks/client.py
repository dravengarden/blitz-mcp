"""Task polling, input submission and cancellation on the async request surface."""

from __future__ import annotations

from dataclasses import dataclass

import anyio

from blitz_mcp.mrtr import ElicitResult
from blitz_mcp.protocol import JsonObject, PolicyError, Rpc, TaskId, object_value, wire

from .state import Task, TaskInfo


def task_created(result: JsonObject) -> TaskInfo:
    if result.get("resultType") != "task":
        raise PolicyError("invalid_task_result")
    return TaskInfo.model_validate(
        {key: value for key, value in result.items() if key not in ("resultType", "_meta")}
    )


@dataclass(frozen=True, slots=True)
class TaskClient:
    rpc: Rpc

    async def get(self, task_id: TaskId) -> Task:
        result = await self.rpc.rpc("tasks/get", {"taskId": task_id})
        if result.get("resultType") != "complete":
            raise PolicyError("invalid_task_result")
        task = Task.model_validate(
            {key: value for key, value in result.items() if key not in ("resultType", "_meta")}
        )
        if task.task_id != task_id:
            raise PolicyError("task_id_mismatch")
        return task

    async def cancel(self, task_id: TaskId) -> None:
        result = await self.rpc.rpc("tasks/cancel", {"taskId": task_id})
        if result.get("resultType") != "complete":
            raise PolicyError("invalid_task_result")

    async def update(self, task_id: TaskId, responses: dict[str, ElicitResult]) -> None:
        result = await self.rpc.rpc(
            "tasks/update",
            object_value(
                {
                    "taskId": task_id,
                    "inputResponses": {key: wire(response) for key, response in responses.items()},
                }
            ),
        )
        if result.get("resultType") != "complete":
            raise PolicyError("invalid_task_result")

    async def wait(self, task_id: TaskId, *, timeout_s: float = 60.0) -> Task:
        """Return on terminal state or input_required; never busy-spin."""
        with anyio.fail_after(timeout_s):
            while True:
                task = await self.get(task_id)
                if task.status != "working":
                    return task
                await anyio.sleep(max(0.05, (task.poll_interval_ms or 1000) / 1000))
