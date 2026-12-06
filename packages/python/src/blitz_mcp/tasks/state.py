"""SEP-2663 task states and cooperative cancellation invariants."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from typing import Literal, Self

from pydantic import Field, field_validator, model_validator

from blitz_mcp.mrtr import InputRequest
from blitz_mcp.protocol import (
    JsonObject,
    Milliseconds,
    NonEmpty,
    OpenModel,
    PolicyError,
    StrictModel,
    TaskId,
    wire,
)

type TaskStatus = Literal["working", "input_required", "completed", "cancelled", "failed"]
type TaskEvent = Literal[
    "tasks/get",
    "tasks/cancel",
    "tasks/update",
    "request_input",
    "cancel_ack",
    "complete",
    "fail",
]
TERMINAL = frozenset({"completed", "cancelled", "failed"})


@dataclass(frozen=True, slots=True)
class TaskState:
    status: TaskStatus
    cancel_requested: bool = False

    def transition(
        self,
        event: TaskEvent,
        *,
        pending: frozenset[str] = frozenset(),
        responses: frozenset[str] = frozenset(),
    ) -> TaskState:
        """Reject every invalid transition, leaving the original state unchanged."""
        if event == "tasks/get":
            return self
        if self.status in TERMINAL:
            raise PolicyError("terminal_task")
        if event == "tasks/cancel":
            return TaskState(self.status, True)
        if event == "cancel_ack" and self.cancel_requested:
            return TaskState("cancelled", True)
        if event == "fail":
            return TaskState("failed", self.cancel_requested)
        if event == "complete" and self.status == "working":
            return TaskState("completed", self.cancel_requested)
        if not self.cancel_requested:
            if event == "request_input" and self.status == "working":
                return TaskState("input_required")
            if event == "tasks/update" and self.status == "input_required" and pending == responses:
                return TaskState("working")
        raise PolicyError("invalid_transition")


_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)


def timestamp(ms: int) -> str:
    return (
        (_EPOCH + timedelta(milliseconds=ms))
        .isoformat(timespec="milliseconds")
        .replace("+00:00", "Z")
    )


def timestamp_ms(value: str) -> int:
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None or "T" not in value:
        raise ValueError("Task timestamps must be timezone-aware")
    delta = parsed.astimezone(UTC) - _EPOCH
    return delta.days * 86_400_000 + delta.seconds * 1000 + delta.microseconds // 1000


class TaskInfo(OpenModel):
    task_id: TaskId
    status: TaskStatus
    created_at: str
    last_updated_at: str
    ttl_ms: Milliseconds | None
    poll_interval_ms: Milliseconds | None = None
    status_message: str | None = None

    @field_validator("created_at", "last_updated_at")
    @classmethod
    def _timestamp(cls, value: str) -> str:
        timestamp_ms(value)
        return value

    @model_validator(mode="after")
    def _time_order(self) -> Self:
        if timestamp_ms(self.last_updated_at) < timestamp_ms(self.created_at):
            raise ValueError("Task timestamps are out of order")
        return self

    def to_wire(self) -> JsonObject:
        return {**wire(self), "ttlMs": self.ttl_ms}

    def expired(self, now_ms: int) -> bool:
        return self.ttl_ms is not None and now_ms >= timestamp_ms(self.created_at) + self.ttl_ms


class TaskError(StrictModel):
    code: int
    message: str


class Task(TaskInfo):
    input_requests: dict[str, InputRequest] | None = None
    result: JsonObject | None = None
    error: TaskError | None = None

    @model_validator(mode="after")
    def _details(self) -> Self:
        if (
            (self.status == "input_required") != (self.input_requests is not None)
            or (self.status == "completed") != (self.result is not None)
            or (self.status == "failed") != (self.error is not None)
        ):
            raise ValueError("Task details do not match status")
        if self.input_requests is not None and not self.input_requests:
            raise ValueError("A pending task must request input")
        if self.result is not None and (
            self.result.get("resultType") != "complete"
            or not isinstance(self.result.get("content"), list)
        ):
            raise ValueError("Completed tasks require a normal call result")
        return self


class TaskRecord(StrictModel):
    principal: NonEmpty
    task: Task
    cancel_requested: bool = False
    input_responses: dict[str, JsonObject] = Field(default_factory=dict)

    @property
    def state(self) -> TaskState:
        return TaskState(self.task.status, self.cancel_requested)


def creation_result(task: TaskInfo, *, negotiated: bool, recorded: bool) -> JsonObject:
    if not negotiated:
        raise PolicyError("missing_client_capability")
    if not recorded:
        raise PolicyError("task_not_durable")
    return {"resultType": "task", **task.to_wire()}
