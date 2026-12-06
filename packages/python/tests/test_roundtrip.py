"""The actual pinned SDK handles in-process, TCP HTTP, and stdio round trips."""

from __future__ import annotations

import socket
import sys
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from functools import partial
from typing import cast

import anyio
import httpx2
import pytest
import uvicorn
from mcp.server.subscriptions import ResourcesListChanged, ResourceUpdated, ToolsListChanged
from mcp.shared.exceptions import MCPError

from blitz_mcp import Client, Server
from blitz_mcp.experimental.v2027_03_30 import (
    EVENTS,
    EXTENSIONS,
    EventOccurrence,
    EventQuery,
    EventService,
    EventType,
    MemoryEventProvider,
    PreviewClient,
    PreviewServer,
)
from blitz_mcp.interop import APP_URI, NOTE_URI, SKILL_URI, documents, make_client, make_server
from blitz_mcp.mrtr import ElicitResult, form
from blitz_mcp.protocol import (
    CLIENT_CAPABILITIES_META,
    SKILLS,
    TASKS,
    UI,
    VERSION,
    VERSION_META,
    JsonObject,
    ResourceUri,
    SkillUri,
    loads,
    object_value,
    objects,
    string,
    wire,
)
from blitz_mcp.resources import SubscriptionFilter
from blitz_mcp.tasks import task_created


class _ReadyServer(uvicorn.Server):
    def __init__(self, config: uvicorn.Config, ready: anyio.Event) -> None:
        super().__init__(config)
        self._ready = ready

    async def startup(self, sockets: list[socket.socket] | None = None) -> None:
        await super().startup(sockets)
        self._ready.set()


@asynccontextmanager
async def live_http(server: Server) -> AsyncGenerator[str]:
    """Bind an ephemeral loopback port before starting the real ASGI server."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        port = cast("tuple[str, int]", listener.getsockname())[1]
        card, catalog = documents()
        app = server.http_app(card=card, catalog=catalog)
        ready = anyio.Event()
        http = _ReadyServer(
            uvicorn.Config(
                app,
                log_level="warning",
                access_log=False,
                lifespan="on",
                timeout_graceful_shutdown=2,
            ),
            ready,
        )
        async with anyio.create_task_group() as group:
            group.start_soon(partial(http.serve, sockets=[listener]))
            try:
                with anyio.fail_after(10):
                    await ready.wait()
                    assert http.started
                yield f"http://127.0.0.1:{port}/mcp"
            finally:
                if server.subscriptions is not None:
                    server.subscriptions.close()
                http.should_exit = True


async def _exercise(client: Client, server: Server) -> None:
    assert client.discovery["supportedVersions"] == [VERSION]
    assert client.negotiated_extensions >= {SKILLS, TASKS, UI}
    listed = objects((await client.list_tools())["tools"])
    names = [string(tool["name"]) for tool in listed]
    assert names == sorted(names)
    assert {"echo", "overflow", "confirm", "app", "start_task"} <= set(names)

    result = await client.call_tool("echo", {"text": "Hello, 世界"})
    assert result["structuredContent"] == {"text": "Hello, 世界"}

    skills = await client.skills.list()
    assert len(skills) == 1
    skill = await client.skills.get(SkillUri(SKILL_URI))
    assert skill == skills[0]
    record = client.skills.approvals.approve(client.skills.origin, client.skills.principal, skill)
    assert client.skills.approvals.matches(record.origin, record.principal, skill)
    assert await client.skills.read_verified(skill, skill.uri) == (
        b"---\nname: demo\ndescription: Sample notes\n---\n# Demo\n"
    )
    assert (
        await client.skills.read_verified(skill, ResourceUri("skill://demo/notes.txt"))
        == b"Sample notes"
    )
    directory = await client.rpc("resources/directory/read", {"uri": "skill://demo"})
    assert [entry["name"] for entry in objects(directory["resources"])] == ["SKILL.md", "notes.txt"]

    resource = await client.read_resource(ResourceUri(NOTE_URI))
    assert objects(resource["contents"])[0]["text"] == "Sample notes"
    assert resource["cacheScope"] == "public"
    assert await client.read_resource(ResourceUri(NOTE_URI)) == resource

    large = await client.call_tool("overflow", {})
    assert object_value(large["structuredContent"])["overflow"] is True
    link = objects(large["content"])[0]
    assert link["type"] == "resource_link"
    full = object_value(loads(await client.read_link(link)))
    assert full["structuredContent"] == {"text": "Sample report. " * 256}

    confirm = await client.call_tool("confirm", {})
    assert confirm["structuredContent"] == {"confirmed": True}

    assert (await client.call_tool("app", {}))["structuredContent"] == {"count": 1}
    ui = (await client.read_resource(ResourceUri(APP_URI)))["contents"]
    assert objects(ui)[0]["mimeType"] == "text/html;profile=mcp-app"
    assert "Sample report" in string(objects(ui)[0]["text"])

    created = task_created(await client.call_tool("start_task", {}))
    assert created.status == "working"
    assert server.tasks is not None
    assert (await client.tasks.get(created.task_id)).status == "working"
    choice = form(
        "Choose a title",
        {
            "type": "object",
            "properties": {"title": {"type": "string"}},
            "required": ["title"],
        },
    )
    await server.tasks.transition(
        "anonymous",
        created.task_id,
        "request_input",
        requests={"title": choice},
    )
    waiting = await client.tasks.wait(created.task_id)
    assert waiting.status == "input_required"
    await client.tasks.update(
        created.task_id, {"title": ElicitResult(action="accept", content={"title": "Sample"})}
    )
    await client.tasks.cancel(created.task_id)
    assert (await server.tasks.get("anonymous", created.task_id)).cancel_requested
    # A worker may finish before acknowledging a cancellation.
    await server.tasks.transition(
        "anonymous",
        created.task_id,
        "complete",
        result={"resultType": "complete", "content": [{"type": "text", "text": "Done"}]},
    )
    done = await client.tasks.wait(created.task_id)
    assert done.status == "completed"
    with pytest.raises(MCPError):
        await client.tasks.cancel(created.task_id)


async def _subscriptions(client: Client, server: Server) -> None:
    assert server.subscriptions is not None
    requested = SubscriptionFilter(
        resources_list_changed=True,
        prompts_list_changed=True,
        resource_subscriptions=[ResourceUri(NOTE_URI), ResourceUri("mem://samples/missing.txt")],
    )
    with anyio.fail_after(10):
        async with client.listen(requested) as stream:
            assert stream.honored.resource_subscriptions == [NOTE_URI]
            assert stream.honored.resources_list_changed is True
            assert stream.honored.prompts_list_changed is None
            await server.subscriptions.publish(ToolsListChanged())
            await server.subscriptions.publish(ResourceUpdated("mem://samples/missing.txt"))
            await server.subscriptions.publish(ResourcesListChanged())
            await server.subscriptions.publish(ResourceUpdated(NOTE_URI))
            iterator = aiter(stream)
            assert await anext(iterator) == ResourcesListChanged()
            assert await anext(iterator) == ResourceUpdated(NOTE_URI)


def test_in_memory_roundtrip() -> None:
    async def run() -> None:
        server = make_server()
        async with make_client(server) as client:
            await _exercise(client, server)
            await _subscriptions(client, server)

    anyio.run(run)


def test_live_http_roundtrip() -> None:
    async def run() -> None:
        server = make_server()
        async with live_http(server) as endpoint:
            async with make_client(endpoint) as client:
                card = await client.server_card()
                assert card.name == "example.test/blitz-interop"
                await _exercise(client, server)
                await _subscriptions(client, server)
            async with httpx2.AsyncClient() as http:
                endpoint_origin = endpoint.rsplit("/", 1)[0]
                catalog = await http.get(endpoint_origin + "/.well-known/ai-catalog.json")
                assert catalog.status_code == 200
                assert object_value(loads(catalog.content)) == wire(documents()[1])

                # Both legacy handshakes and inconsistent routing mirrors fail.
                old = await http.post(
                    endpoint,
                    json={
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "initialize",
                        "params": {},
                    },
                )
                assert old.status_code == 400
                assert "mcp-session-id" not in old.headers
                standing = await http.get(endpoint)
                assert standing.status_code == 405
                payload: JsonObject = {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "skills/get",
                    "params": {
                        "uri": SKILL_URI,
                        "_meta": {
                            VERSION_META: VERSION,
                            CLIENT_CAPABILITIES_META: {"extensions": {SKILLS: {}}},
                        },
                    },
                }
                mismatch = await http.post(
                    endpoint,
                    json=payload,
                    headers={
                        "Mcp-Protocol-Version": VERSION,
                        "Mcp-Method": "skills/get",
                        "Mcp-Name": "skill://wrong/SKILL.md",
                        "Accept": "application/json, text/event-stream",
                    },
                )
                error = object_value(loads(mismatch.content))
                assert "error" in error
                assert "result" not in error

    anyio.run(run)


def test_std_io_interop_cli() -> None:
    async def run() -> None:
        with anyio.fail_after(30):
            process = await anyio.run_process(
                [
                    sys.executable,
                    "-m",
                    "blitz_mcp.interop",
                    "--mode",
                    "client",
                    "--transport",
                    "stdio",
                    "--tool",
                    "confirm",
                ]
            )
        assert object_value(loads(process.stdout))["structuredContent"] == {"confirmed": True}
        with anyio.fail_after(10):
            result = await anyio.run_process(
                [
                    sys.executable,
                    "-m",
                    "blitz_mcp.interop",
                    "--mode",
                    "server",
                ],
                input=b'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}\n',
            )
        assert "error" in object_value(loads(result.stdout))

    anyio.run(run)


def test_stable_import_and_negotiation_isolation() -> None:
    async def run() -> None:
        process = await anyio.run_process(
            [
                sys.executable,
                "-c",
                (
                    "import sys; import blitz_mcp; "
                    "assert not any(n.startswith('blitz_mcp.experimental') for n in sys.modules)"
                ),
            ]
        )
        assert process.returncode == 0
        server = make_server(preview=True)
        async with Client(server) as client:
            caps = object_value(client.discovery["capabilities"])
            assert not (object_value(caps.get("extensions", {})).keys() & EXTENSIONS)
            with pytest.raises(ValueError, match="unsupported_method"):
                await client.rpc("events/list")
        with pytest.raises(ValueError, match="unsupported_extension"):
            Client(server, extensions={EVENTS: {}})
        with pytest.raises(ValueError, match="preview_disabled"):
            PreviewServer("sample", preview=False)
        with pytest.raises(ValueError, match="preview_disabled"):
            PreviewClient(server, preview=False)

    anyio.run(run)


def test_preview_http_roundtrip() -> None:
    async def run() -> None:
        server = make_server(preview=True)
        async with (
            live_http(server) as endpoint,
            PreviewClient(
                endpoint,
                preview=True,
                skills=True,
                tasks=True,
                apps=True,
            ) as client,
        ):
            assert client.negotiated_extensions >= EXTENSIONS
            events = await client.list_events()
            assert events[0].name == "notes.updated"
            assert (await client.poll_events(EventQuery(name=events[0].name))).events == []
            assert (await client.rpc("interceptors/list"))["interceptors"] == []
            assert "tools" in await client.variant_rpc("tools/list", "compact")
            with pytest.raises(MCPError):
                await client.variant_rpc("tools/list", "missing")

            result = await client.call_tool(
                "upload_sample",
                {
                    "files": [
                        {"id": "sample", "mimeType": "text/plain", "size": 4},
                    ]
                },
            )
            assert result["resultType"] == "upload_required"
            assert objects(result["uploads"])[0]["fileId"] == "sample"
            inline = await client.call_tool(
                "upload_sample",
                {
                    "files": [
                        {"id": "sample", "mimeType": "text/plain", "size": 3, "data": "YWJj"},
                    ]
                },
            )
            assert inline["structuredContent"] == {"files": 1}

            uri = "mem://samples/files/note.txt"
            created = await client.rpc(
                "resources/write",
                {
                    "uri": uri,
                    "contents": {"text": "Sample"},
                    "ifNoneMatch": "*",
                },
            )
            revision = string(created["revision"])
            stat = await client.rpc("resources/stat", {"uri": uri})
            assert stat["revision"] == revision
            assert (
                objects((await client.read_resource(ResourceUri(uri)))["contents"])[0]["text"]
                == "Sample"
            )
            with pytest.raises(MCPError):
                await client.rpc(
                    "resources/write",
                    {
                        "uri": uri,
                        "contents": {"text": "Changed"},
                        "ifMatch": "stale",
                    },
                )
            updated = await client.rpc(
                "resources/write",
                {
                    "uri": uri,
                    "contents": {"text": "Changed"},
                    "ifMatch": revision,
                },
            )
            assert updated["revision"] != revision
            deleted = await client.rpc(
                "resources/delete", {"uri": uri, "ifMatch": updated["revision"]}
            )
            assert objects(deleted["changes"])[0]["effect"] == "deleted"

    anyio.run(run)


@pytest.mark.parametrize("http", [False, True], ids=["memory", "http"])
def test_preview_event_stream(http: bool) -> None:
    async def run() -> None:
        event_type = EventType(
            name="notes.updated",
            description="Sample update",
            delivery=["poll", "push"],
            input_schema={"type": "object"},
            payload_schema={
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
            },
        )
        provider = MemoryEventProvider([event_type])
        server = PreviewServer("sample", preview=True, events=EventService(provider))
        sample = EventOccurrence(
            event_id="event-1",
            name=event_type.name,
            timestamp="2027-03-30T12:00:00Z",
            data={"id": "one"},
        )
        await provider.publish(sample)
        await provider.publish(sample)

        async def exercise(client: PreviewClient) -> None:
            with anyio.fail_after(10):
                async with client.stream_events(
                    EventQuery(name=event_type.name, heartbeat_ms=10)
                ) as stream:
                    iterator = aiter(stream)
                    assert (await anext(iterator)).event_id == "event-1"
                    await provider.publish(
                        EventOccurrence(
                            event_id="event-2",
                            name=event_type.name,
                            timestamp=sample.timestamp,
                            data={"id": "two"},
                        )
                    )
                    assert (await anext(iterator)).event_id == "event-2"

        if http:
            async with (
                live_http(server) as endpoint,
                PreviewClient(
                    endpoint,
                    preview=True,
                    requested_extensions=[EVENTS],
                ) as client,
            ):
                await exercise(client)
        else:
            async with PreviewClient(server, preview=True, requested_extensions=[EVENTS]) as client:
                await exercise(client)

    anyio.run(run)


def test_live_http_authorization_scope_isolation() -> None:
    from starlette.requests import Request

    from blitz_mcp.protocol import (
        CachePolicy,
        PolicyError,
        RequestContext,
        Tool,
        ToolCall,
        tool_result,
    )
    from blitz_mcp.resources import (
        MemoryOverflowStore,
        OverflowMiddleware,
        ResourceContent,
        ResourceRouter,
        ResponseCache,
    )
    from blitz_mcp.server import SDKContext
    from blitz_mcp.skills import MemorySkillProvider, SkillCatalog
    from blitz_mcp.tasks import MemoryTaskStore, TaskManager

    async def principal(ctx: SDKContext) -> str:
        # Synthetic test stand-in for an application's authenticated scope resolver.
        request: object = ctx.request
        if isinstance(request, Request):
            scope = request.headers.get("x-sample-scope")
            if scope in ("tenant-a", "tenant-b"):
                return scope
        raise PolicyError("permission_denied")

    async def run() -> None:
        router = ResourceRouter()
        uri = ResourceUri("mem://samples/private.txt")
        router.add_static(
            ResourceContent(uri=uri, text="Private sample"),
            policy=CachePolicy(ttl_ms=60_000, cache_scope="public"),
            principals=frozenset({"tenant-a"}),
        )
        skill_source = MemorySkillProvider.from_files(
            "demo",
            {"SKILL.md": b"---\nname: demo\ndescription: Sample\n---\n"},
            principals=frozenset({"tenant-a"}),
        )
        manager = TaskManager(MemoryTaskStore())
        server = Server(
            "sample",
            resources=router,
            skills=SkillCatalog([skill_source], ttl_ms=60_000),
            tasks=manager,
            principal=principal,
            overflow=OverflowMiddleware(MemoryOverflowStore(), threshold_bytes=100),
        )

        async def report(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
            return tool_result(structured_content={"text": "Sample" * 100})

        async def task(ctx: RequestContext, _call: ToolCall) -> JsonObject:
            return await manager.create(ctx)

        server.add_tool(Tool(name="report", input_schema={"type": "object"}), report)
        server.add_tool(Tool(name="task", input_schema={"type": "object"}), task)
        cache = ResponseCache(share_public=True)
        async with (
            live_http(server) as endpoint,
            httpx2.AsyncClient(headers={"x-sample-scope": "tenant-a"}) as http_a,
            httpx2.AsyncClient(headers={"x-sample-scope": "tenant-b"}) as http_b,
            Client(
                endpoint,
                skills=True,
                tasks=True,
                authorization_scope="tenant-a",
                http_client=http_a,
                cache=cache,
            ) as a,
            Client(
                endpoint,
                skills=True,
                tasks=True,
                authorization_scope="tenant-b",
                http_client=http_b,
                cache=cache,
            ) as b,
        ):
            assert len(await a.skills.list()) == 1
            assert await b.skills.list() == []
            assert (await a.read_resource(uri))["cacheScope"] == "private"
            with pytest.raises(MCPError):
                await b.read_resource(uri)
            large = await a.call_tool("report")
            link = objects(large["content"])[0]
            with pytest.raises(MCPError):
                await b.read_link(link)
            assert await a.read_link(link)
            task_id = task_created(await a.call_tool("task")).task_id
            with pytest.raises(MCPError):
                await b.tasks.get(task_id)
            assert (await a.tasks.get(task_id)).status == "working"

    anyio.run(run)
