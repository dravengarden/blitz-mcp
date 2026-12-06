"""Deterministic synthetic server/client for cross-language interoperability tests."""

from __future__ import annotations

from blitz_mcp import Client, Server
from blitz_mcp.client import ClientTransport
from blitz_mcp.discovery import AiCatalog, AiCatalogEntry, Remote, ServerCard
from blitz_mcp.mrtr import (
    ContinuationCodec,
    ElicitResult,
    FormParams,
    InputRequest,
    form,
    input_required,
    validate_responses,
)
from blitz_mcp.protocol import (
    VERSION,
    CachePolicy,
    JsonObject,
    RequestContext,
    ResourceUri,
    Tool,
    ToolCall,
    object_value,
    objects,
    string,
    tool_result,
)
from blitz_mcp.resources import (
    MemoryOverflowStore,
    OverflowMiddleware,
    ResourceContent,
    ResourceRouter,
    Subscriptions,
)
from blitz_mcp.skills import MemorySkillProvider, SkillCatalog
from blitz_mcp.tasks import MemoryTaskStore, TaskManager
from blitz_mcp.ui import App, summary_result

SKILL_URI = "skill://demo/SKILL.md"
NOTE_URI = "mem://samples/notes.txt"
APP_URI = "ui://samples/report.html"
_SAMPLE_SKILL = b"---\nname: demo\ndescription: Sample notes\n---\n# Demo\n"


def documents() -> tuple[ServerCard, AiCatalog]:
    card = ServerCard(
        name="example.test/blitz-interop",
        version="2.0.0",
        description="Synthetic interop server",
        remotes=[Remote(url="https://example.test/mcp", supported_protocol_versions=[VERSION])],
    )
    return card, AiCatalog(
        entries=[
            AiCatalogEntry(
                identifier="urn:air:example.test:mcp:blitz",
                data=card,
            )
        ]
    )


def make_server(*, preview: bool = False) -> Server:
    resources = ResourceRouter(list_policy=CachePolicy(ttl_ms=1000, cache_scope="public"))
    resources.add_static(
        ResourceContent(uri=ResourceUri(NOTE_URI), text="Sample notes", mime_type="text/plain"),
        name="Notes",
        policy=CachePolicy(ttl_ms=1000, cache_scope="public"),
    )
    skills = SkillCatalog(
        [
            MemorySkillProvider.from_files(
                "demo",
                {"SKILL.md": _SAMPLE_SKILL, "notes.txt": b"Sample notes"},
            )
        ]
    )
    tasks = TaskManager(MemoryTaskStore())
    overflow = OverflowMiddleware(MemoryOverflowStore(), threshold_bytes=1024)
    subscriptions = Subscriptions()
    codec = ContinuationCodec()
    echo_schema: JsonObject = {
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
    }
    echo_tool = Tool(name="echo", input_schema=echo_schema)
    overflow_tool = Tool(name="overflow", input_schema={"type": "object"})
    confirm_tool = Tool(name="confirm", input_schema={"type": "object"})
    task_tool = Tool(name="start_task", input_schema={"type": "object"})
    app = App.create(
        Tool(name="app", input_schema={"type": "object"}),
        ResourceUri(APP_URI),
        "<html><body>Sample report</body></html>",
        summary_budget=256,
    )
    descriptors = [echo_tool, overflow_tool, confirm_tool, task_tool, app.tool]
    if preview:
        # The import/registration boundary is deliberately below the flag.
        from blitz_mcp.experimental.v2027_03_30 import (
            FILES,
            EventService,
            EventType,
            FileInput,
            InterceptorChain,
            MemoryEventProvider,
            PreviewServer,
            RevisionedFilesystem,
            UploadTarget,
            Variant,
            VariantCatalog,
            plan_uploads,
            upload_required,
        )

        upload_tool = Tool(
            name="upload_sample",
            input_schema={
                "type": "object",
                "properties": {"files": {"type": "array"}},
                "required": ["files"],
            },
        )
        descriptors.append(upload_tool)
        server = PreviewServer(
            "blitz-interop",
            preview=True,
            resources=resources,
            skills=skills,
            tasks=tasks,
            overflow=overflow,
            subscriptions=subscriptions,
            files=True,
            events=EventService(
                MemoryEventProvider(
                    [
                        EventType(
                            name="notes.updated",
                            description="Sample update",
                            delivery=["poll", "push"],
                            input_schema={"type": "object"},
                            payload_schema={"type": "object"},
                        )
                    ]
                )
            ),
            interceptors=InterceptorChain(),
            variants=VariantCatalog(
                (
                    Variant(id="standard", description="Standard"),
                    Variant(id="compact", description="Compact"),
                ),
                {"standard": descriptors, "compact": descriptors},
            ),
            filesystem=RevisionedFilesystem(ResourceUri("mem://samples/files")),
        )

        async def upload(ctx: RequestContext, call: ToolCall) -> JsonObject:
            ctx.require(FILES)
            files = [
                FileInput.model_validate(entry) for entry in objects(call.arguments.get("files"))
            ]
            if call.request_state is not None:
                codec.verify(
                    call.request_state, principal=ctx.principal, method=ctx.method, name=call.name
                )
            ids = plan_uploads(files, max_size=1 << 20, upload_supported=True)
            if not ids:
                return summary_result({"files": len(files)})
            token = codec.issue(principal=ctx.principal, method=ctx.method, name=call.name)
            return upload_required(
                [
                    UploadTarget(
                        file_id=item,
                        url="https://example.test/upload",
                        credentials="omit",
                        method="PUT",
                    )
                    for item in ids
                ],
                token,
            )

        server.add_tool(upload_tool, upload, extension=FILES)
    else:
        server = Server(
            "blitz-interop",
            resources=resources,
            skills=skills,
            tasks=tasks,
            overflow=overflow,
            subscriptions=subscriptions,
        )

    async def echo(_ctx: RequestContext, call: ToolCall) -> JsonObject:
        message = string(call.arguments.get("text"))
        return tool_result(
            [{"type": "text", "text": message}], structured_content={"text": message}
        )

    async def large(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
        message = "Sample report. " * 256
        return tool_result(
            [{"type": "text", "text": message}], structured_content={"text": message}
        )

    choice = form(
        "Confirm sample?",
        {
            "type": "object",
            "properties": {"approved": {"type": "boolean"}},
            "required": ["approved"],
            "additionalProperties": False,
        },
    )

    async def confirm(ctx: RequestContext, call: ToolCall) -> JsonObject:
        if call.request_state is None:
            return input_required(
                {"choice": choice},
                codec.issue(
                    principal=ctx.principal,
                    method=ctx.method,
                    name=call.name,
                ),
            )
        codec.verify(call.request_state, principal=ctx.principal, method=ctx.method, name=call.name)
        responses = validate_responses({"choice": choice}, call.input_responses or {})
        response = responses["choice"]
        if response.action != "accept":
            return summary_result({"confirmed": False})
        return summary_result({"confirmed": (response.content or {}).get("approved") is True})

    async def start_task(ctx: RequestContext, _call: ToolCall) -> JsonObject:
        return await tasks.create(ctx)

    async def show_app(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
        return app.result({"count": 1})

    app.register(server, resources)
    for descriptor, handler in (
        (echo_tool, echo),
        (overflow_tool, large),
        (confirm_tool, confirm),
        (task_tool, start_task),
        (app.tool, show_app),
    ):
        server.add_tool(descriptor, handler)
    return server


async def _sample_confirmation(_key: str, request: InputRequest) -> ElicitResult:
    # Only the authored synthetic demo is auto-answered; a remote form or URL
    # outside this exact fixture is declined. No login/browser/upload is started.
    if isinstance(request.params, FormParams) and request.params.message == "Confirm sample?":
        properties = object_value(request.params.requested_schema.get("properties"))
        if properties == {"approved": {"type": "boolean"}}:
            return ElicitResult(action="accept", content={"approved": True})
    return ElicitResult(action="decline")


def make_client(transport: ClientTransport, *, preview: bool = False, raw: bool = False) -> Client:
    if preview:
        from blitz_mcp.experimental.v2027_03_30 import PreviewClient

        return PreviewClient(
            transport,
            preview=True,
            skills=True,
            tasks=True,
            apps=True,
            elicitation=True,
            input_handler=None if raw else _sample_confirmation,
        )
    return Client(
        transport,
        skills=True,
        tasks=True,
        apps=True,
        elicitation=True,
        input_handler=None if raw else _sample_confirmation,
    )
