"""Application-owned A2A 1.0 JSON-RPC boundary, separate from MCP.

The peer is a deterministic local reviewer, not a general agent SDK.
Only blocking SendMessage and GetTask are implemented.
"""

from __future__ import annotations

from dataclasses import dataclass
from time import monotonic
from typing import Literal, Protocol, Self
from uuid import uuid4

import anyio
import httpx2
from blitz_mcp.protocol import JsonObject, JsonValue, integer, loads, object_value, objects, string
from pydantic import BaseModel, ConfigDict, Field, model_validator
from starlette.requests import Request
from starlette.responses import JSONResponse

from .transport import read_bounded

A2A_VERSION = "1.0"
MAX_MESSAGE_BYTES = 4096


class ReviewSummary(BaseModel):
    """The only application data permitted across the peer boundary."""

    model_config = ConfigDict(strict=True, frozen=True, extra="forbid", hide_input_in_errors=True)
    records: int = Field(ge=1, le=100)
    flagged: int = Field(ge=0, le=100)

    @model_validator(mode="after")
    def counts(self) -> Self:
        if self.flagged > self.records:
            raise ValueError("Invalid sample counts")
        return self

    def as_json(self) -> JsonObject:
        return {"records": self.records, "flagged": self.flagged}


@dataclass(frozen=True, slots=True)
class ReviewOutcome:
    task_id: str
    flagged: int
    recommendation: Literal["needs-review", "clear"]

    def as_json(self) -> JsonObject:
        # This ID is explicitly A2A-owned, not the MCP taskId.
        return {
            "a2aTaskId": self.task_id,
            "flagged": self.flagged,
            "recommendation": self.recommendation,
        }


class Reviewer(Protocol):
    async def review(self, summary: ReviewSummary) -> ReviewOutcome: ...


def agent_card(endpoint: str) -> JsonObject:
    return {
        "name": "Synthetic quality reviewer",
        "description": "Return a deterministic review of aggregate inspection counts.",
        "version": "0.1.0",
        "supportedInterfaces": [
            {"url": endpoint, "protocolBinding": "JSONRPC", "protocolVersion": A2A_VERSION}
        ],
        "capabilities": {"streaming": False, "pushNotifications": False},
        "defaultInputModes": ["application/json"],
        "defaultOutputModes": ["application/json"],
        "skills": [
            {
                "id": "review-counts",
                "name": "Review counts",
                "description": "Classify a bounded aggregate report.",
                "tags": ["synthetic", "review"],
            }
        ],
    }


def rpc_error(request_id: JsonValue, code: int, message: str) -> JSONResponse:
    return JSONResponse(
        {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}
    )


class LocalReviewPeer:
    """One local agent with a bounded, expiring store of completed A2A tasks."""

    def __init__(self, endpoint: str) -> None:
        self._endpoint = endpoint
        self._tasks: dict[str, tuple[float, JsonObject]] = {}

    async def card(self, _request: Request) -> JSONResponse:
        return JSONResponse(agent_card(self._endpoint))

    def _send_message(self, params: JsonObject) -> JsonObject:
        if set(params) - {"message", "configuration"}:
            raise ValueError("Unsupported peer parameters")
        configuration = object_value(params.get("configuration", {}))
        if (
            configuration.get("returnImmediately", False) is not False
            or configuration.get("acceptedOutputModes", ["application/json"])
            != ["application/json"]
            or set(configuration) - {"acceptedOutputModes", "returnImmediately"}
        ):
            raise ValueError("Only blocking summary review is supported")
        message = object_value(params["message"])
        if (
            message.get("role") != "ROLE_USER"
            or set(message) != {"messageId", "role", "parts"}
            or not string(message.get("messageId"))
        ):
            raise ValueError("Only a new review message is supported")
        parts = objects(message.get("parts"))
        if len(parts) != 1 or set(parts[0]) != {"data"}:
            raise ValueError("Expected a compact summary data part")
        summary = ReviewSummary.model_validate(parts[0]["data"])
        task_id = "a2a-" + uuid4().hex
        task: JsonObject = {
            "id": task_id,
            "contextId": uuid4().hex,
            "status": {"state": "TASK_STATE_COMPLETED"},
            "artifacts": [
                {
                    "artifactId": uuid4().hex,
                    "name": "review",
                    "parts": [
                        {
                            "data": {
                                "flagged": summary.flagged,
                                "recommendation": "needs-review" if summary.flagged else "clear",
                            }
                        }
                    ],
                }
            ],
        }
        if len(self._tasks) >= 64:
            raise ValueError("Peer capacity reached")
        self._tasks[task_id] = (monotonic() + 120.0, task)
        return {"task": task}

    async def rpc(self, request: Request) -> JSONResponse:
        request_id: JsonValue = None
        try:
            with anyio.fail_after(5):
                body = object_value(loads(await read_bounded(request, MAX_MESSAGE_BYTES)))
            request_id = body.get("id")
            if not isinstance(request_id, str) and type(request_id) is not int:
                return rpc_error(None, -32600, "Invalid request")
            if body.get("jsonrpc") != "2.0":
                return rpc_error(request_id, -32600, "Invalid request")
            if request.headers.get("a2a-version") != A2A_VERSION:
                return rpc_error(request_id, -32009, "Version not supported")
            if request.headers.get("content-type", "").split(";")[0] != "application/json":
                return rpc_error(request_id, -32600, "Expected JSON")
            params = object_value(body.get("params"))
            now = monotonic()
            self._tasks = {key: entry for key, entry in self._tasks.items() if entry[0] > now}
            if body.get("method") == "SendMessage":
                result = self._send_message(params)
            elif body.get("method") == "GetTask":
                if set(params) != {"id"}:
                    raise ValueError("Expected a peer task ID")
                task_id = string(params.get("id"))
                if task_id not in self._tasks:
                    return rpc_error(request_id, -32001, "Task not found")
                result = self._tasks[task_id][1]
            else:
                return rpc_error(request_id, -32601, "Method not found")
            return JSONResponse({"jsonrpc": "2.0", "id": request_id, "result": result})
        except (ValueError, KeyError, TimeoutError):
            return rpc_error(request_id, -32602, "Invalid review request")


async def bounded_json(response: httpx2.Response) -> JsonObject:
    response.raise_for_status()
    body = bytearray()
    async for chunk in response.aiter_bytes():
        if len(body) + len(chunk) > MAX_MESSAGE_BYTES:
            raise ValueError("Peer response exceeds budget")
        body.extend(chunk)
    return object_value(loads(bytes(body)))


class A2AReviewer:
    """Call exactly the configured peer; card metadata cannot redirect requests."""

    def __init__(self, origin: str) -> None:
        self._origin = origin
        self._endpoint = origin + "/a2a"

    async def review(self, summary: ReviewSummary) -> ReviewOutcome:
        async with httpx2.AsyncClient(
            timeout=3.0, trust_env=False, follow_redirects=False
        ) as client:
            async with client.stream("GET", self._origin + "/.well-known/agent-card.json") as card:
                advertised = await bounded_json(card)
            if (
                advertised.get("supportedInterfaces")
                != agent_card(self._endpoint)["supportedInterfaces"]
            ):
                raise ValueError("Unexpected peer interface")
            request_id = uuid4().hex
            async with client.stream(
                "POST",
                self._endpoint,
                headers={"A2A-Version": A2A_VERSION},
                json={
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "method": "SendMessage",
                    "params": {
                        "message": {
                            "messageId": uuid4().hex,
                            "role": "ROLE_USER",
                            "parts": [{"data": summary.as_json()}],
                        },
                        "configuration": {
                            "acceptedOutputModes": ["application/json"],
                            "returnImmediately": False,
                        },
                    },
                },
            ) as response:
                envelope = await bounded_json(response)
            if envelope.get("jsonrpc") != "2.0" or envelope.get("id") != request_id:
                raise ValueError("Uncorrelated review response")
            task = object_value(object_value(envelope.get("result")).get("task"))
            if object_value(task.get("status")).get("state") != "TASK_STATE_COMPLETED":
                raise ValueError("This sample requires a completed peer task")
            task_id = string(task.get("id"))
            if not task_id.startswith("a2a-") or len(task_id) != 36:
                raise ValueError("Invalid peer task ID")
            artifact = objects(task.get("artifacts"))
            if len(artifact) != 1:
                raise ValueError("Unexpected review artifact count")
            parts = objects(artifact[0].get("parts"))
            if len(parts) != 1:
                raise ValueError("Unexpected review part count")
            value = object_value(parts[0].get("data"))
            flagged = integer(value.get("flagged"))
            recommendation = value.get("recommendation")
            expected = "needs-review" if summary.flagged else "clear"
            if flagged != summary.flagged or recommendation != expected:
                raise ValueError("Invalid review result")
            return ReviewOutcome(
                task_id, flagged, "needs-review" if recommendation == "needs-review" else "clear"
            )
