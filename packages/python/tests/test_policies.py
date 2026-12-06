"""Negative paths, integrity, ownership, TTL boundaries and persistence."""

from __future__ import annotations

from collections.abc import Sequence
from pathlib import Path

import anyio
import pytest
from mcp.shared.exceptions import MCPError

from blitz_mcp import Client, Server
from blitz_mcp.discovery import AiCatalogEntry, RegistryServer, Remote, ServerCard
from blitz_mcp.mrtr import (
    ContinuationCodec,
    ElicitResult,
    InputRequest,
    InputRequired,
    MrtrClient,
    form,
    input_required,
    url_input,
    validate_response,
)
from blitz_mcp.protocol import (
    SKILLS,
    TASKS,
    CachePolicy,
    ContinuationToken,
    JsonObject,
    PolicyError,
    RequestContext,
    ResourceUri,
    Sha256Digest,
    SkillUri,
    TaskId,
    Tool,
    ToolCall,
    canonical_bytes,
    loads,
    objects,
    sha256,
    string,
    tool_result,
)
from blitz_mcp.resources import (
    MemoryOverflowStore,
    OverflowMiddleware,
    ResourceContent,
    ResourceRouter,
    ResponseCache,
    TemplateDescriptor,
    TemplateVariables,
    guard_path,
)
from blitz_mcp.skills import (
    MAX_SKILL_BYTES,
    MAX_SKILL_FILES,
    Approval,
    ApprovalStore,
    DirectorySkillProvider,
    DynamicSkillProvider,
    MemorySkillProvider,
    Skill,
    SkillCatalog,
    SkillEntry,
    build_manifest,
    parse_frontmatter,
)
from blitz_mcp.tasks import MemoryTaskStore, SQLiteTaskStore, TaskManager, task_created
from blitz_mcp.ui import Csp

_SKILL = b"---\r\nname: demo\r\ndescription: Sample notes\r\n---\r\n# Demo\r\n"
_TOOL_SCHEMA: JsonObject = {"type": "object"}


def context(principal: str = "tenant-a", method: str = "tools/call") -> RequestContext:
    return RequestContext(principal, method, {"extensions": {SKILLS: {}, TASKS: {}}}, {})


def test_validated_identifiers_and_canonical_json() -> None:
    assert ResourceUri("mem://samples/test") == "mem://samples/test"
    assert SkillUri("skill://demo/SKILL.md") == "skill://demo/SKILL.md"
    assert Sha256Digest(sha256(b"sample")).startswith("sha256:")
    with pytest.raises(ValueError, match="Invalid identifier"):
        ResourceUri("relative/path")
    with pytest.raises(ValueError, match="Invalid resource URI"):
        ResourceUri("mem://samples/a%GG")
    with pytest.raises(ValueError, match="Invalid skill path"):
        SkillUri("skill://demo/../SKILL.md")
    with pytest.raises(ValueError, match="Invalid identifier"):
        Sha256Digest("sha256:" + "F" * 64)
    with pytest.raises(ValueError, match="Invalid identifier"):
        ContinuationToken("")
    with pytest.raises(ValueError, match="Invalid identifier"):
        TaskId("")
    assert canonical_bytes({"z": "é", "a": ["<", 1, True]}) == b'{"a":["<",1,true],"z":"\xc3\xa9"}'
    for invalid in ('{"key":1,"key":2}', "1e0", "0.5", "9007199254740992", '{"é":1}', '"\\ud800"'):
        with pytest.raises(
            ValueError,
            match=r"Duplicate JSON key|canonical JSON|Canonical JSON|surrogates not allowed",
        ):
            loads(invalid, canonical_subset=True)


def test_frontmatter_and_manifest_bounds() -> None:
    parsed = parse_frontmatter(_SKILL, "demo")
    assert parsed.description == "Sample notes"
    entry = build_manifest("demo", {"SKILL.md": _SKILL, "sample.bin": b"\x00\xff"})
    assert entry.resources != "dynamic"
    assert entry.resources[0].digest == sha256(_SKILL), "hash raw CRLF bytes"
    for raw in (
        b"---\nname: demo\ndescription: Test\nmetadata:\n  key: one\n  key: two\n---\n",
        b"---\nname: demo\ndescription: Test\nmetadata:\n  key: true\n---\n",
        b"---\nname: demo\ndescription: Test\nextra: &x [1]\ncopy: *x\n---\n",
        b"---\nname: other\ndescription: Test\n---\n",
    ):
        with pytest.raises(PolicyError, match="invalid_frontmatter"):
            parse_frontmatter(raw, "demo")
    with pytest.raises(PolicyError, match="invalid_skill"):
        build_manifest(
            "demo",
            {
                "SKILL.md": _SKILL,
                **{f"sample-{n}.txt": b"x" for n in range(MAX_SKILL_FILES)},
            },
        )
    with pytest.raises(PolicyError, match="invalid_skill"):
        build_manifest("demo", {"SKILL.md": _SKILL, "large.bin": b"x" * MAX_SKILL_BYTES})
    with pytest.raises(PolicyError, match="invalid_skill"):
        build_manifest("demo", {"SKILL.md": _SKILL, "../sample": b"x"})


def test_directory_nested_skills_and_symlink_refusal(tmp_path: Path) -> None:
    root = tmp_path / "demo"
    child = root / "nested"
    child.mkdir(parents=True)
    (root / "SKILL.md").write_bytes(_SKILL)
    (child / "SKILL.md").write_bytes(b"---\nname: nested\ndescription: Nested sample\n---\n")
    (child / "sample.bin").write_bytes(b"\x00\xff")
    provider = DirectorySkillProvider(root, namespace="samples")

    async def run() -> None:
        entries = await provider.entries(context())
        assert len(entries) == 2
        parent = next(entry.skill for entry in entries if entry.skill.frontmatter.name == "demo")
        nested = next(entry.skill for entry in entries if entry.skill.frontmatter.name == "nested")
        assert parent.resources != "dynamic"
        assert nested.resources != "dynamic"
        assert len(parent.resources) == 3
        assert len(nested.resources) == 2
        # Nested files are in both manifests, with the exact same raw digest.
        assert {item.uri: item.digest for item in parent.resources}[nested.uri] == sha256(
            (child / "SKILL.md").read_bytes()
        )

        (root / "linked.txt").symlink_to(child / "sample.bin")
        with pytest.raises(PolicyError, match="invalid_skill"):
            await provider.entries(context())
        (root / "linked.txt").unlink()
        (root / "linked-dir").symlink_to(child, target_is_directory=True)
        with pytest.raises(PolicyError, match="invalid_skill"):
            await provider.entries(context())

    anyio.run(run)


def test_multisource_filter_and_dynamic_skill() -> None:
    async def read(_ctx: RequestContext, _uri: ResourceUri) -> bytes:
        return b"live"

    dynamic = Skill.model_validate(
        {
            "uri": "skill://live/SKILL.md",
            "frontmatter": {"name": "live", "description": "Dynamic notes"},
            "resources": "dynamic",
        }
    )

    async def generate(_ctx: RequestContext) -> Sequence[SkillEntry]:
        return [SkillEntry(dynamic, read, frozenset({"tenant-b"}))]

    static = MemorySkillProvider.from_files(
        "demo",
        {"SKILL.md": _SKILL, "note.txt": b"secret fixture"},
        principals=frozenset({"tenant-a"}),
    )
    catalog = SkillCatalog([static, DynamicSkillProvider(generate)])

    async def run() -> None:
        a, b = context("tenant-a"), context("tenant-b")
        a_doc = await catalog.list(a)
        b_doc = await catalog.list(b)
        assert [entry["uri"] for entry in objects(a_doc["skills"])] == ["skill://demo/SKILL.md"]
        assert [entry["uri"] for entry in objects(b_doc["skills"])] == ["skill://live/SKILL.md"]
        assert a_doc["cacheScope"] == b_doc["cacheScope"] == "private"
        with pytest.raises(PolicyError, match="not_found"):
            await catalog.read(b, ResourceUri("skill://demo/note.txt"))
        with pytest.raises(PolicyError, match="not_found"):
            await catalog.directory(b, ResourceUri("skill://demo"))
        assert objects((await catalog.read(b, dynamic.uri))["contents"])[0]["text"] == "live"
        assert (await catalog.read(b, dynamic.uri))["ttlMs"] == 0
        with pytest.raises(PolicyError, match="not_content_bound"):
            ApprovalStore().approve("sample-origin", "tenant-b", dynamic)

    anyio.run(run)


def test_live_skill_digest_change_invalidates_approval() -> None:
    content = [b"before"]
    invalidated: list[Approval] = []

    async def generate(ctx: RequestContext) -> Sequence[SkillEntry]:
        provider = MemorySkillProvider.from_files(
            "demo",
            {"SKILL.md": _SKILL, "note.txt": content[0]},
        )
        return await provider.entries(ctx)

    async def run() -> None:
        catalog = SkillCatalog([DynamicSkillProvider(generate)], ttl_ms=0)
        server = Server("sample", skills=catalog)
        approvals = ApprovalStore(invalidated.append)
        async with Client(
            server,
            skills=True,
            approvals=approvals,
            origin="sample-origin",
            authorization_scope="tenant-a",
        ) as client:
            skill = await client.skills.get(SkillUri("skill://demo/SKILL.md"))
            approval = approvals.approve("sample-origin", "tenant-a", skill)
            assert (
                await client.skills.read_verified(skill, ResourceUri("skill://demo/note.txt"))
                == b"before"
            )
            content[0] = b"after"
            with pytest.raises(PolicyError, match="digest_mismatch"):
                await client.skills.read_verified(skill, ResourceUri("skill://demo/note.txt"))
            assert invalidated == [approval]
            new = await client.skills.get(skill.uri)
            assert not approvals.matches("sample-origin", "tenant-a", new)
            approval = approvals.approve("sample-origin", "tenant-a", new)
            content[0] = b"latest"
            await client.skills.list()
            assert invalidated[-1] == approval

    anyio.run(run)


def test_resource_template_guard_and_private_access() -> None:
    async def read(
        _ctx: RequestContext, uri: ResourceUri, variables: TemplateVariables
    ) -> ResourceContent:
        value = variables.get("name")
        assert isinstance(value, str)
        return ResourceContent(uri=uri, text=value)

    async def run() -> None:
        router = ResourceRouter(max_bytes=32)
        router.add_template(
            TemplateDescriptor(name="Note", uri_template="mem://samples/notes/{name}{?page}"),
            read,
            root=ResourceUri("mem://samples/notes"),
            principals=frozenset({"tenant-a"}),
            policy=CachePolicy(ttl_ms=100, cache_scope="public"),
        )
        uri = ResourceUri("mem://samples/notes/hello%20world?page=2")
        match = await router.resolve(context(), uri)
        assert match.content.text == "hello world"
        assert match.policy.cache_scope == "private"
        with pytest.raises(PolicyError, match="not_found"):
            await router.resolve(context("tenant-b"), uri)
        for unsafe in (
            "mem://samples/notes/../other",
            "mem://samples/notes/%2e%2e/other",
            "mem://samples/notes/%252e%252e/other",
            "mem://samples/notes-extra/other",
            "mem://samples/notes/%5cother",
        ):
            with pytest.raises(PolicyError):
                guard_path("mem://samples/notes", unsafe)

    anyio.run(run)


def test_cache_expiry_scope_origin_and_generation() -> None:
    now = [1000]
    cache = ResponseCache(clock=lambda: now[0], share_public=True)
    key = cache.key("server-a", "resources/read", {"uri": "mem://samples/note"})
    result = CachePolicy(ttl_ms=500, cache_scope="private").result(contents=[{"text": "Sample"}])
    cache.put(key, "tenant-a", result)
    assert cache.get(key, "tenant-b") is None
    assert (
        cache.get(cache.key("server-b", key.method, {"uri": "mem://samples/note"}), "tenant-a")
        is None
    )
    observed = cache.get(key, "tenant-a")
    assert observed == result
    assert observed is not None
    observed["contents"] = []
    assert cache.get(key, "tenant-a") == result
    now[0] = 1500
    assert cache.get(key, "tenant-a") is None
    generation = cache.generation
    cache.invalidate("server-a")
    cache.put(key, "tenant-a", result, generation=generation)
    assert cache.get(key, "tenant-a") is None
    public = CachePolicy(ttl_ms=200, cache_scope="public").result(contents=[])
    cache.put(key, "tenant-a", public)
    assert cache.get(key, "tenant-b") == public


def test_overflow_ttl_and_principal_binding() -> None:
    now = [1000]

    async def run() -> None:
        store = MemoryOverflowStore(clock=lambda: now[0], max_entries=2)
        middleware = OverflowMiddleware(store, threshold_bytes=10, ttl_ms=500)
        result = await middleware.apply(
            context(), tool_result([{"type": "text", "text": "Sample"}], is_error=True)
        )
        assert result["isError"] is True
        uri = ResourceUri(string(objects(result["content"])[0]["uri"]))
        with pytest.raises(PolicyError, match="not_found"):
            await middleware.read(context("tenant-b"), uri)
        now[0] = 1499
        assert (await middleware.read(context(), uri))["ttlMs"] == 1
        now[0] = 1500
        with pytest.raises(PolicyError, match="not_found"):
            await middleware.read(context(), uri)

    anyio.run(run)


def test_continuation_authentication_and_binding() -> None:
    now = [1000]
    codec = ContinuationCodec(b"\x01" * 32, max_ttl_ms=1000, clock=lambda: now[0])
    token = codec.issue(principal="tenant-a", method="tools/call", name="confirm", ttl_ms=500)
    claims = codec.verify(token, principal="tenant-a", method="tools/call", name="confirm")
    assert claims.expires_at_ms == 1500
    payload, signature = token.split(".")
    tampered = ContinuationToken(
        payload + "." + ("A" if signature[0] != "A" else "B") + signature[1:]
    )
    with pytest.raises(PolicyError, match="invalid_continuation"):
        codec.verify(tampered, principal="tenant-a", method="tools/call", name="confirm")
    for principal, method, name in (
        ("tenant-b", "tools/call", "confirm"),
        ("tenant-a", "resources/read", "confirm"),
        ("tenant-a", "tools/call", "other"),
    ):
        with pytest.raises(PolicyError, match="binding_mismatch"):
            codec.verify(token, principal=principal, method=method, name=name)
    now[0] = 1500
    with pytest.raises(PolicyError, match="expired_or_not_yet_valid"):
        codec.verify(token, principal="tenant-a", method="tools/call", name="confirm")


def test_mrtr_url_mode_and_round_limit() -> None:
    request = url_input("Review sample", "https://example.test/review")
    token = ContinuationToken("synthetic-state")
    intermediate = input_required({"review": request}, token)
    # Some SDKs serialize an empty content list on the MRTR alternate arm.
    assert InputRequired.model_validate({**intermediate, "content": []}).request_state == token
    validate_response(request, ElicitResult(action="accept"))
    with pytest.raises(PolicyError):
        validate_response(request, ElicitResult(action="accept", content={"unexpected": True}))

    class Repeats:
        async def rpc(self, _method: str, _params: JsonObject | None = None) -> JsonObject:
            return input_required({"review": request}, token)

    async def decline(_key: str, _request: InputRequest) -> ElicitResult:
        return ElicitResult(action="decline")

    async def run() -> None:
        raw = MrtrClient(Repeats(), decline, max_rounds=2)
        with pytest.raises(PolicyError, match="input_round_limit"):
            await raw.call("tools/call", {"name": "review"})

        server = Server("sample")

        async def handler(_ctx: RequestContext, call: ToolCall) -> JsonObject:
            if call.request_state is None:
                return input_required({"review": request}, token)
            assert call.request_state == token
            assert call.input_responses == {"review": {"action": "decline"}}
            return tool_result(structured_content={"reviewed": False})

        server.add_tool(Tool(name="review", input_schema=_TOOL_SCHEMA), handler)
        async with Client(server, input_handler=decline) as client:
            assert (await client.call_tool("review", {}))["structuredContent"] == {
                "reviewed": False
            }
        async with Client(server) as client:
            with pytest.raises(MCPError):
                await client.call_tool("review", {})

    anyio.run(run)


@pytest.mark.parametrize("persistent", [False, True], ids=["memory", "sqlite"])
def test_task_store_transitions_and_persistence(tmp_path: Path, persistent: bool) -> None:
    now = [1_000]
    backing = tmp_path / "tasks.sqlite"

    async def run() -> None:
        store = (
            SQLiteTaskStore(backing, clock=lambda: now[0])
            if persistent
            else MemoryTaskStore(clock=lambda: now[0])
        )
        manager = TaskManager(store, clock=lambda: now[0])
        created = task_created(
            await manager.create(context(), ttl_ms=1000, task_id=TaskId("task-a"))
        )
        other = TaskId("task-other")
        await manager.create(context(), ttl_ms=None, task_id=other)
        if persistent:
            manager = TaskManager(
                SQLiteTaskStore(backing, clock=lambda: now[0]), clock=lambda: now[0]
            )
        assert (await manager.get("tenant-a", other)).task.ttl_ms is None
        with pytest.raises(PolicyError, match="not_found"):
            await manager.get("tenant-b", created.task_id)
        request = form(
            "Choose title",
            {"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]},
        )
        await manager.transition(
            "tenant-a", created.task_id, "request_input", requests={"choice": request}
        )
        with pytest.raises(PolicyError):
            await manager.transition(
                "tenant-a",
                created.task_id,
                "tasks/update",
                responses={"wrong": {"action": "accept"}},
            )
        with pytest.raises(PolicyError):
            await manager.transition(
                "tenant-a",
                created.task_id,
                "tasks/update",
                responses={"choice": {"action": "accept", "content": {"title": 1}}},
            )
        await manager.transition(
            "tenant-a",
            created.task_id,
            "tasks/update",
            responses={"choice": {"action": "accept", "content": {"title": "Sample"}}},
        )
        await manager.transition("tenant-a", created.task_id, "tasks/cancel")

        completed: list[str] = []

        async def finish(event: str) -> None:
            try:
                if event == "complete":
                    await manager.transition(
                        "tenant-a", created.task_id, "complete", result=tool_result()
                    )
                else:
                    await manager.transition("tenant-a", created.task_id, "cancel_ack")
                completed.append(event)
            except PolicyError:
                pass

        async with anyio.create_task_group() as group:
            group.start_soon(finish, "complete")
            group.start_soon(finish, "cancel_ack")
        assert len(completed) == 1
        terminal = await manager.get("tenant-a", created.task_id)
        assert terminal.task.status in ("completed", "cancelled")
        assert terminal.cancel_requested
        with pytest.raises(PolicyError, match="terminal_task"):
            await manager.transition(
                "tenant-a", created.task_id, "request_input", requests={"choice": request}
            )
        now[0] = 2000
        with pytest.raises(PolicyError, match="not_found"):
            await manager.get("tenant-a", created.task_id)
        assert (await manager.get("tenant-a", other)).task.status == "working"

    anyio.run(run)


def test_discovery_document_and_ui_validators() -> None:
    base = {
        "$schema": "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
        "name": "example.test/sample",
        "version": "2.0.0",
        "description": "Sample server",
        "remotes": [
            {
                "type": "streamable-http",
                "url": "https://example.test/mcp",
                "supportedProtocolVersions": ["2026-07-28"],
            }
        ],
    }
    card = ServerCard.model_validate(base)
    assert card.remotes == [
        Remote(url="https://example.test/mcp", supported_protocol_versions=["2026-07-28"])
    ]
    with pytest.raises(ValueError, match="must not embed"):
        ServerCard.model_validate({**base, "tools": []})
    with pytest.raises(ValueError, match="not both"):
        AiCatalogEntry(identifier="urn:sample", url="https://example.test/card", data=card)
    with pytest.raises(ValueError, match="requires remotes or packages"):
        RegistryServer.model_validate(
            {"name": "example.test/sample", "description": "Sample", "version": "2.0.0"}
        )
    with pytest.raises(ValueError, match="explicit HTTPS origins"):
        Csp(connect_domains=["*"])


def test_overflow_respects_advertised_output_schema() -> None:
    from blitz_mcp.protocol import application_validator, object_value

    async def run() -> None:
        server = Server("sample", overflow=OverflowMiddleware(MemoryOverflowStore(), 100))
        tool = Tool(
            name="report",
            input_schema={"type": "object"},
            output_schema={
                "type": "object",
                "$defs": {"text": {"type": "string"}},
                "properties": {"text": {"$ref": "#/$defs/text"}},
                "required": ["text"],
                "additionalProperties": False,
            },
        )

        async def handler(_ctx: RequestContext, _call: ToolCall) -> JsonObject:
            return tool_result(structured_content={"text": "sample" * 100})

        server.add_tool(tool, handler)
        async with Client(server) as client:
            listing = await client.list_tools()
            advertised = object_value(objects(listing["tools"])[0]["outputSchema"])
            result = await client.call_tool("report")
            assert application_validator(advertised).is_valid(result["structuredContent"])
            assert application_validator(advertised).is_valid({"text": "sample"})
            assert not application_validator(advertised).is_valid({"text": False})
            assert await client.read_link(objects(result["content"])[0])

    anyio.run(run)
