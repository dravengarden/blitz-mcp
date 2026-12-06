"""Opt-in validator/mutator descriptors and deterministic async interception."""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from typing import Literal, Self

from pydantic import Field, model_validator

from blitz_mcp.protocol import (
    JsonObject,
    JsonValue,
    NonEmpty,
    OpenModel,
    PolicyError,
    Registrar,
    RequestContext,
    StrictModel,
    complete,
    json_value,
    wire,
)

from .core import INTERCEPTORS

type Phase = Literal["request", "response"]


class Hook(StrictModel):
    events: list[NonEmpty] = Field(min_length=1)
    phase: Phase


class Interceptor(OpenModel):
    name: NonEmpty
    type: Literal["validation", "mutation"]
    hooks: list[Hook] = Field(min_length=1)
    mode: Literal["active", "audit"] | None = None
    fail_open: bool | None = None
    priority_hint: int | dict[Phase, int] | None = None
    version: str | None = None
    description: str | None = None
    config_schema: JsonObject | None = None
    compat: JsonObject | None = None

    def matches(self, event: str, phase: Phase) -> bool:
        return any(
            hook.phase == phase and (event in hook.events or "*" in hook.events)
            for hook in self.hooks
        )

    def priority(self, phase: Phase) -> int:
        if isinstance(self.priority_hint, dict):
            return self.priority_hint.get(phase, 0)
        return self.priority_hint or 0


class ValidationDecision(OpenModel):
    interceptor: NonEmpty
    type: Literal["validation"] = "validation"
    phase: Phase
    valid: bool
    severity: Literal["info", "warn", "error"] | None = None
    messages: list[JsonObject] | None = None

    @model_validator(mode="after")
    def _no_mutation(self) -> Self:
        if "payload" in (self.__pydantic_extra__ or {}):
            raise ValueError("Validators cannot return a mutated payload")
        return self


class MutationDecision(OpenModel):
    interceptor: NonEmpty
    type: Literal["mutation"] = "mutation"
    phase: Phase
    modified: bool
    payload: JsonValue


def order_interceptors(
    interceptors: Sequence[Interceptor],
    event: str,
    phase: Phase,
) -> tuple[list[Interceptor], list[Interceptor]]:
    names = {item.name for item in interceptors}
    if len(names) != len(interceptors):
        raise PolicyError("duplicate_name")
    matched = [item for item in interceptors if item.matches(event, phase)]
    return (
        sorted((item for item in matched if item.type == "validation"), key=lambda item: item.name),
        sorted(
            (item for item in matched if item.type == "mutation"),
            key=lambda item: (item.priority(phase), item.name),
        ),
    )


type InterceptorHandler = Callable[
    [RequestContext, Phase, JsonValue], Awaitable[ValidationDecision | MutationDecision]
]


@dataclass(frozen=True, slots=True)
class InterceptorBinding:
    descriptor: Interceptor
    handler: InterceptorHandler


class InterceptorChain:
    """Run trusted local callbacks; remote descriptors never become executable code."""

    def __init__(self, bindings: Sequence[InterceptorBinding] = ()) -> None:
        self._bindings = {binding.descriptor.name: binding for binding in bindings}
        if len(self._bindings) != len(bindings):
            raise PolicyError("duplicate_name")

    async def apply(self, ctx: RequestContext, phase: Phase, payload: JsonValue) -> JsonValue:
        validators, mutators = order_interceptors(
            [binding.descriptor for binding in self._bindings.values()],
            ctx.method,
            phase,
        )
        current = json_value(payload)
        for item in [*validators, *mutators]:
            try:
                decision = await self._bindings[item.name].handler(ctx, phase, json_value(current))
                if (
                    decision.interceptor != item.name
                    or decision.phase != phase
                    or decision.type != item.type
                ):
                    raise PolicyError("invalid_interceptor_decision")
            except Exception:
                if item.fail_open or item.mode == "audit":
                    continue
                raise PolicyError("interceptor_failed") from None
            if item.mode == "audit":
                continue
            if isinstance(decision, ValidationDecision) and not decision.valid:
                raise PolicyError("interceptor_refused")
            if isinstance(decision, MutationDecision) and decision.modified:
                current = json_value(decision.payload)
        return current

    def register(self, server: Registrar) -> None:
        server.advertise(INTERCEPTORS)

        async def list_interceptors(_ctx: RequestContext, _params: JsonObject) -> JsonObject:
            return complete(
                interceptors=[
                    wire(binding.descriptor) for _, binding in sorted(self._bindings.items())
                ]
            )

        server.add_method("interceptors/list", list_interceptors, extension=INTERCEPTORS)
