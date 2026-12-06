"""Asynchronous, bounded MRTR orchestration with an explicit input callback."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass

from blitz_mcp.protocol import JsonObject, PolicyError, Rpc, object_value, wire

from .input import ElicitResult, InputRequest, InputRequired, validate_response

type InputHandler = Callable[[str, InputRequest], Awaitable[ElicitResult]]


@dataclass(frozen=True, slots=True)
class MrtrClient:
    rpc: Rpc
    handler: InputHandler
    max_rounds: int = 8

    def __post_init__(self) -> None:
        if self.max_rounds <= 0:
            raise ValueError("MRTR round limit must be positive")

    async def resolve(self, method: str, params: JsonObject, result: JsonObject) -> JsonObject:
        """Retry the original request with correlated responses and opaque state."""
        for _ in range(self.max_rounds):
            if result.get("resultType") != "input_required":
                return result
            request = InputRequired.model_validate(result)
            answers: dict[str, JsonObject] = {}
            for key, item in request.input_requests.items():
                answer = await self.handler(key, item)
                validate_response(item, answer)
                answers[key] = wire(answer)
            result = await self.rpc.rpc(
                method,
                object_value(
                    {
                        **params,
                        "inputResponses": answers,
                        "requestState": request.request_state,
                    }
                ),
            )
        if result.get("resultType") == "input_required":
            raise PolicyError("input_round_limit")
        return result

    async def call(self, method: str, params: JsonObject) -> JsonObject:
        return await self.resolve(method, params, await self.rpc.rpc(method, params))
