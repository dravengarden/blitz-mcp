"""Exporter-level assertions: propagation is separate from bounded attributes."""

from __future__ import annotations

import anyio
import pytest
from mcp.shared.exceptions import MCPError
from opentelemetry import trace
from opentelemetry.sdk.metrics import MeterProvider
from opentelemetry.sdk.metrics.export import InMemoryMetricReader
from opentelemetry.sdk.trace import TracerProvider
from opentelemetry.sdk.trace.export import SimpleSpanProcessor
from opentelemetry.sdk.trace.export.in_memory_span_exporter import InMemorySpanExporter

from blitz_mcp import Client, Server
from blitz_mcp.observability import Telemetry, extract_context, inject_context
from blitz_mcp.protocol import JsonObject, RequestContext, Tool, ToolCall, tool_result


def test_spans_metrics_and_trace_propagation() -> None:
    exporter = InMemorySpanExporter()
    tracer = TracerProvider()
    tracer.add_span_processor(SimpleSpanProcessor(exporter))
    reader = InMemoryMetricReader()
    meter = MeterProvider(metric_readers=[reader])
    telemetry = Telemetry(
        tracer=tracer.get_tracer("blitz-test"), meter=meter.get_meter("blitz-test")
    )
    trace_meta: JsonObject = {
        "traceparent": "00-11111111111111111111111111111111-2222222222222222-01",
        "tracestate": "sample=trace-state",
        "baggage": "sample.region=test",
    }
    parent = extract_context(trace_meta)
    assert parent is not None

    async def run() -> None:
        server = Server("sample", telemetry=telemetry)

        async def handle(ctx: RequestContext, call: ToolCall) -> JsonObject:
            assert trace.get_current_span().get_span_context().trace_id == int("1" * 32, 16)
            assert "traceparent" in ctx.meta
            return tool_result(structured_content={"answer": call.arguments["value"]})

        async def fail(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
            raise RuntimeError("private exception fixture")

        server.add_tool(Tool(name="private-sample-tool", input_schema={"type": "object"}), handle)
        server.add_tool(Tool(name="private-failure", input_schema={"type": "object"}), fail)
        async with Client(server, telemetry=telemetry) as client:
            with tracer.get_tracer("blitz-test").start_as_current_span(
                "synthetic-parent", context=parent
            ):
                carrier = inject_context()
                assert carrier.get("traceparent") is not None
                assert (
                    await client.rpc(
                        "tools/call",
                        {
                            "name": "private-sample-tool",
                            "arguments": {"value": "private argument fixture"},
                            "_meta": carrier,
                        },
                    )
                )["structuredContent"] == {"answer": "private argument fixture"}
                with pytest.raises(MCPError):
                    await client.call_tool("private-failure")

    try:
        anyio.run(run)
        spans = [span for span in exporter.get_finished_spans() if span.name != "synthetic-parent"]
        assert spans
        assert {span.name for span in spans} <= {"server/discover", "tools/call"}
        for span in spans:
            attrs = dict(span.attributes or {})
            assert set(attrs) <= {
                "mcp.method.name",
                "gen_ai.operation.name",
                "gen_ai.tool.name",
                "blitz.outcome",
                "error.type",
            }
            assert "private" not in repr(attrs)
            assert not span.events
            if span.name == "tools/call":
                assert attrs["gen_ai.tool.name"] == "other"
        assert any((span.attributes or {}).get("blitz.outcome") == "error" for span in spans)
        data = reader.get_metrics_data()
        assert data is not None
        assert "private" not in repr(data)
    finally:
        tracer.shutdown()
        meter.shutdown()
