"""Preview model and behavior assertions beyond the shared structural fixtures."""

from __future__ import annotations

import anyio
import pytest
from mcp.shared.exceptions import MCPError
from pydantic import ValidationError

from blitz_mcp.experimental.v2027_03_30 import (
    CreateMessageRequestParams,
    ElicitRequestFormParams,
    ElicitRequestURLParams,
    ElicitResult,
    Interceptor,
    InterceptorBinding,
    InterceptorChain,
    ListRootsResult,
    MutationDecision,
    PreviewClient,
    PreviewServer,
    ValidationDecision,
    Variant,
    VariantCatalog,
)
from blitz_mcp.experimental.v2027_03_30.interceptors import Hook, Phase
from blitz_mcp.mrtr import ElicitResult as StableElicitResult
from blitz_mcp.mrtr import FormParams, UrlParams
from blitz_mcp.protocol import (
    JsonObject,
    JsonValue,
    RequestContext,
    Tool,
    ToolCall,
    object_value,
    objects,
    string,
    tool_result,
    wire,
)


def test_restored_meta_is_preview_only() -> None:
    meta: JsonObject = {"example.test/sample": "metadata"}
    schema: JsonObject = {"type": "object", "properties": {"title": {"type": "string"}}}
    form_doc = {"mode": "form", "message": "Choose title", "requestedSchema": schema, "_meta": meta}
    url_doc = {
        "mode": "url",
        "message": "Review sample",
        "url": "https://example.test/review",
        "_meta": meta,
    }
    response_doc = {"action": "accept", "_meta": meta}
    for model, stable, data in (
        (ElicitRequestFormParams, FormParams, form_doc),
        (ElicitRequestURLParams, UrlParams, url_doc),
        (ElicitResult, StableElicitResult, response_doc),
    ):
        assert wire(model.model_validate(data))["_meta"] == meta
        with pytest.raises(ValidationError, match="Extra inputs are not permitted"):
            stable.model_validate(data)
    sampling = CreateMessageRequestParams.model_validate(
        {
            "messages": [{"role": "user", "content": {"type": "text", "text": "Sample"}}],
            "maxTokens": 32,
            "_meta": meta,
        }
    )
    roots = ListRootsResult.model_validate(
        {"roots": [{"uri": "file:///sample/notes"}], "_meta": meta}
    )
    assert wire(sampling)["_meta"] == wire(roots)["_meta"] == meta


def test_variant_catalog_and_interceptor_execution() -> None:
    calls: list[str] = []
    hook = Hook(events=["tools/call"], phase="request")
    validate = Interceptor(name="validate", type="validation", hooks=[hook])
    mutate = Interceptor(name="mutate", type="mutation", hooks=[hook])

    async def validator(
        _ctx: RequestContext, phase: Phase, payload: JsonValue
    ) -> ValidationDecision:
        calls.append("validate")
        return ValidationDecision(
            interceptor="validate", phase=phase, valid=object_value(payload).get("text") != "refuse"
        )

    async def mutator(_ctx: RequestContext, phase: Phase, payload: JsonValue) -> MutationDecision:
        calls.append("mutate")
        return MutationDecision(
            interceptor="mutate",
            phase=phase,
            modified=True,
            payload={
                **object_value(payload),
                "text": string(object_value(payload).get("text")).upper(),
            },
        )

    standard = Tool(
        name="echo",
        input_schema={
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
        },
    )
    compact = Tool(
        name="echo",
        input_schema={
            "type": "object",
            "properties": {"text": {"type": "string", "maxLength": 6}},
            "required": ["text"],
        },
    )
    chain = InterceptorChain(
        [InterceptorBinding(mutate, mutator), InterceptorBinding(validate, validator)]
    )

    async def run() -> None:
        server = PreviewServer(
            "sample",
            preview=True,
            interceptors=chain,
            variants=VariantCatalog(
                (
                    Variant(id="standard", description="Default"),
                    Variant(id="compact", description="Compact"),
                ),
                {"standard": [standard], "compact": [compact]},
            ),
        )

        async def echo(_ctx: RequestContext, call: ToolCall) -> JsonObject:
            return tool_result(structured_content=call.arguments)

        server.add_tool(standard, echo)
        async with PreviewClient(server, preview=True) as client:
            listed = await client.variant_rpc("tools/list", "compact")
            assert listed["cacheScope"] == "private"
            assert objects(listed["tools"])[0]["inputSchema"] == compact.input_schema
            result = await client.variant_rpc(
                "tools/call", "compact", {"name": "echo", "arguments": {"text": "sample"}}
            )
            assert result["structuredContent"] == {"text": "SAMPLE"}
            assert calls == ["validate", "mutate"]
            with pytest.raises(MCPError):
                await client.call_tool("echo", {"text": "refuse"})
            assert calls[-1] == "validate"
            with pytest.raises(MCPError):
                await client.variant_rpc(
                    "tools/call", "compact", {"name": "echo", "arguments": {"text": "too long"}}
                )

    anyio.run(run)
