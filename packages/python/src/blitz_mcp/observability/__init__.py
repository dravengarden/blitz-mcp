"""SEP-414 W3C propagation and bounded, content-free telemetry.

Propagation metadata is not a telemetry attribute. Neither arguments, resource
URIs, arbitrary tool names, baggage, nor exception messages enter our sink.
"""

from __future__ import annotations

import re
import time
from collections.abc import Generator, Mapping
from contextlib import contextmanager
from typing import Literal

import anyio
from opentelemetry import metrics, trace
from opentelemetry.baggage.propagation import W3CBaggagePropagator
from opentelemetry.context import Context
from opentelemetry.propagators.composite import CompositePropagator
from opentelemetry.trace.propagation.tracecontext import TraceContextTextMapPropagator
from opentelemetry.trace.status import StatusCode

from blitz_mcp.protocol import JsonObject, JsonValue, PolicyError

_TRACE_PARENT = re.compile(r"00-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})")
_PROPAGATOR = CompositePropagator([TraceContextTextMapPropagator(), W3CBaggagePropagator()])
_TRACE_KEYS = ("traceparent", "tracestate", "baggage")

_ENUMS: Mapping[str, frozenset[str]] = {
    "mcp.method.name": frozenset(
        {
            "tools/call",
            "tools/list",
            "resources/read",
            "resources/list",
            "server/discover",
            "skills/list",
            "skills/get",
            "tasks/get",
            "tasks/update",
            "tasks/cancel",
            "subscriptions/listen",
            "other",
        }
    ),
    "gen_ai.operation.name": frozenset({"execute_tool", "other"}),
    "gen_ai.tool.name": frozenset({"summarize", "lookup", "other"}),
    "error.type": frozenset({"invalid_argument", "permission_denied", "internal", "other"}),
    "blitz.outcome": frozenset({"ok", "error", "cancelled"}),
}


def trace_context(meta: Mapping[str, JsonValue]) -> dict[str, str]:
    """Select only W3C propagation fields with a valid v00 traceparent."""
    carrier: dict[str, str] = {}
    for key in _TRACE_KEYS:
        if key in meta:
            value = meta[key]
            if (
                not isinstance(value, str)
                or len(value.encode("utf-8")) > 8192
                or "\r" in value
                or "\n" in value
            ):
                raise PolicyError("invalid_trace_context")
            carrier[key] = value
    if carrier:
        parent = _TRACE_PARENT.fullmatch(carrier.get("traceparent", ""))
        if parent is None or parent[1] == "0" * 32 or parent[2] == "0" * 16:
            raise PolicyError("invalid_trace_context")
    return carrier


def extract_context(meta: Mapping[str, JsonValue]) -> Context | None:
    carrier = trace_context(meta)
    return _PROPAGATOR.extract(carrier) if carrier else None


def inject_context(meta: JsonObject | None = None) -> JsonObject:
    """Add the ambient W3C context, leaving non-trace MCP metadata untouched."""
    result = dict(meta or {})
    carrier: dict[str, str] = {}
    _PROPAGATOR.inject(carrier)
    if carrier.get("traceparent"):
        result.update(trace_context(carrier))
    return result


def redact(attributes: Mapping[str, JsonValue]) -> dict[str, str]:
    """Export only the profile's fixed enum dimensions and values."""
    clean: dict[str, str] = {}
    for key, allowed in _ENUMS.items():
        if key not in attributes:
            continue
        value = attributes[key]
        if isinstance(value, str) and value in allowed:
            clean[key] = value
        elif "other" in allowed:
            clean[key] = "other"
    return clean


class Telemetry:
    """OpenTelemetry API adapter (no exporter or SDK required by the library)."""

    def __init__(
        self,
        *,
        tracer: trace.Tracer | None = None,
        meter: metrics.Meter | None = None,
    ) -> None:
        self._tracer = tracer or trace.get_tracer("blitz_mcp")
        meter = meter or metrics.get_meter("blitz_mcp")
        self._requests = meter.create_counter("blitz.mcp.requests", unit="{request}")
        self._duration = meter.create_histogram("blitz.mcp.request.duration", unit="s")

    @contextmanager
    def span(
        self,
        method: str,
        *,
        tool_name: str | None = None,
        meta: JsonObject | None = None,
        kind: Literal["client", "server"] = "server",
    ) -> Generator[None]:
        raw: JsonObject = {"mcp.method.name": method, "blitz.outcome": "ok"}
        if method == "tools/call":
            raw["gen_ai.operation.name"] = "execute_tool"
            if tool_name is not None:
                raw["gen_ai.tool.name"] = tool_name
        attributes = redact(raw)
        span_kind = trace.SpanKind.SERVER if kind == "server" else trace.SpanKind.CLIENT
        parent = extract_context(meta or {})
        start = time.monotonic()
        with self._tracer.start_as_current_span(
            attributes["mcp.method.name"],
            kind=span_kind,
            context=parent,
            attributes=attributes,
            record_exception=False,
            set_status_on_exception=False,
        ) as span:
            try:
                yield
            except BaseException as exc:
                if isinstance(exc, anyio.get_cancelled_exc_class()):
                    attributes["blitz.outcome"] = "cancelled"
                else:
                    attributes["blitz.outcome"] = "error"
                    attributes["error.type"] = (
                        "invalid_argument" if isinstance(exc, ValueError) else "internal"
                    )
                    span.set_status(StatusCode.ERROR)
                raise
            finally:
                span.set_attributes(attributes)
                self._requests.add(1, attributes)
                self._duration.record(time.monotonic() - start, attributes)
