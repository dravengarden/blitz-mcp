"""Run the actual loopback MCP/A2A server in stable and explicitly preview modes."""

from __future__ import annotations

import base64
import hashlib
import re
import subprocess
import sys
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager

import anyio
import httpx2
import pytest
from anyio.streams.buffered import BufferedByteReceiveStream
from blitz_mcp import VERSION, Client
from blitz_mcp.protocol import (
    SKILLS,
    TASKS,
    UI,
    JsonObject,
    ResourceUri,
    SkillUri,
    compact_json,
    object_value,
    objects,
    string,
)
from blitz_mcp.tasks import task_created
from mcp.shared.exceptions import MCPError


@asynccontextmanager
async def running_server(*, preview: bool = False) -> AsyncGenerator[str]:
    args = [sys.executable, "-m", "report_demo", "--port", "0"]
    if preview:
        args.append("--preview")
    process = await anyio.open_process(args, stdout=subprocess.PIPE, stderr=None)
    try:
        assert process.stdout is not None
        buffered = BufferedByteReceiveStream(process.stdout)
        with anyio.fail_after(10):
            endpoint = (await buffered.receive_until(b"\n", 1024)).decode("utf-8")
        assert endpoint.startswith("http://127.0.0.1:")
        yield endpoint
    finally:
        with anyio.CancelScope(shield=True):
            if process.returncode is None:
                process.terminate()
                with anyio.move_on_after(5):
                    await process.wait()
                if process.returncode is None:
                    process.kill()
                    await process.wait()
            await process.aclose()


async def stable_round_trip() -> None:
    async with running_server() as endpoint:
        origin = endpoint.removesuffix("/mcp")
        async with httpx2.AsyncClient(timeout=5.0, trust_env=False) as http:
            card = await http.get(origin + "/mcp/server-card")
            card.raise_for_status()
            assert object_value(card.json())["name"] == "example.test/python-apps-a2a"
            agent = await http.get(origin + "/.well-known/agent-card.json")
            agent.raise_for_status()
            assert object_value(agent.json())["supportedInterfaces"] == [
                {"url": origin + "/a2a", "protocolBinding": "JSONRPC", "protocolVersion": "1.0"}
            ]
            assert (await http.put(origin + "/uploads/absent", content=b"demo")).status_code == 404
            async with Client(
                endpoint, skills=True, tasks=True, apps=True, http_client=http
            ) as client:
                discovered = await client.rpc("server/discover")
                assert discovered["supportedVersions"] == [VERSION]
                assert client.negotiated_extensions == {SKILLS, TASKS, UI}
                tools = objects((await client.rpc("tools/list")).get("tools"))
                assert [tool["name"] for tool in tools] == ["show_report", "start_review"]
                ui = object_value(object_value(tools[0]["_meta"])["ui"])
                assert ui["resourceUri"] == "ui://reports/quality.html"
                assert ui["visibility"] == ["model", "app"]
                assert "csp" not in ui

                result = await client.call_tool("show_report")
                assert result["structuredContent"] == {"records": 3, "flagged": 1}
                assert len(compact_json(result)) < 512
                assert b"<html" not in compact_json(result)
                html_result = await client.read_resource(ResourceUri(string(ui["resourceUri"])))
                content = objects(html_result.get("contents"))[0]
                assert content["mimeType"] == "text/html;profile=mcp-app"
                assert "<details>" in string(content["text"])
                csp = object_value(object_value(content["_meta"])["ui"])
                assert csp["csp"] == {
                    "connectDomains": [],
                    "resourceDomains": [],
                    "frameDomains": [],
                    "baseUriDomains": [],
                }
                counts = await client.read_resource(ResourceUri("mem://reports/summary"))
                assert counts["cacheScope"] == "public"
                assert counts["ttlMs"] == 60_000

                entries = await client.skills.list()
                assert len(entries) == 1
                skill = await client.skills.get(SkillUri("skill://report-review/SKILL.md"))
                assert b"Review a report" in await client.skills.read_verified(skill, skill.uri)
                assert b"aggregate counts" in await client.skills.read_verified(
                    skill, ResourceUri("skill://report-review/guide.md")
                )
                with pytest.raises(MCPError):
                    await client.call_tool("import_note", {})
                # MCP task owns its lifecycle; the A2A peer owns a separate task.
                handle = task_created(await client.call_tool("start_review"))
                task = await client.tasks.wait(handle.task_id, timeout_s=10)
                assert task.status == "completed"
                assert task.result is not None
                summary = object_value(task.result["structuredContent"])
                assert summary["recommendation"] == "needs-review"
                assert summary["flagged"] == 1
                a2a_id = string(summary["a2aTaskId"])
                assert a2a_id != handle.task_id

                async def get_a2a(task_id: str) -> JsonObject:
                    response = await http.post(
                        origin + "/a2a",
                        headers={"A2A-Version": "1.0"},
                        json={
                            "jsonrpc": "2.0",
                            "id": 1,
                            "method": "GetTask",
                            "params": {"id": task_id},
                        },
                    )
                    response.raise_for_status()
                    return object_value(response.json())

                delegated = object_value((await get_a2a(a2a_id))["result"])
                assert delegated["id"] == a2a_id
                assert object_value(delegated["status"])["state"] == "TASK_STATE_COMPLETED"
                assert "error" in await get_a2a(handle.task_id)
                with pytest.raises(MCPError):
                    await client.rpc("tasks/get", {"taskId": a2a_id})
                refused = await http.post(
                    origin + "/a2a",
                    headers={"A2A-Version": "1.0"},
                    json={"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}},
                )
                assert object_value(object_value(refused.json())["error"])["code"] == -32601


async def preview_round_trip() -> None:
    # Tests opt in independently from the normal client/server entrypoints.
    from blitz_mcp.experimental.v2027_03_30 import (
        FILES,
        INTERCEPTORS,
        PreviewClient,
        UploadRequired,
    )

    async with running_server(preview=True) as endpoint:
        origin = endpoint.removesuffix("/mcp")
        async with httpx2.AsyncClient(timeout=5.0, trust_env=False, follow_redirects=False) as http:
            # Preview server does not expose its draft tools to a stable peer.
            async with Client(endpoint, http_client=http) as stable:
                assert not {FILES, INTERCEPTORS} & stable.negotiated_extensions
                assert "import_note" not in [
                    tool["name"] for tool in objects((await stable.rpc("tools/list")).get("tools"))
                ]
            async with PreviewClient(
                endpoint, preview=True, requested_extensions={FILES, INTERCEPTORS}, http_client=http
            ) as client:
                assert {FILES, INTERCEPTORS} <= client.negotiated_extensions
                declared = objects((await client.rpc("interceptors/list")).get("interceptors"))
                assert {string(entry["name"]) for entry in declared} == {
                    "normalize-label",
                    "validate-label",
                }
                raw = b"Sample note\nSecond line\n"
                arguments: JsonObject = {
                    "label": "  Sample Note  ",
                    "files": [
                        {
                            "id": "sample-note",
                            "mimeType": "text/plain",
                            "size": len(raw),
                            "digest": {
                                "algorithm": "sha-256",
                                "value": base64.urlsafe_b64encode(hashlib.sha256(raw).digest())
                                .rstrip(b"=")
                                .decode(),
                            },
                        }
                    ],
                }
                with pytest.raises(MCPError):
                    await client.call_tool("import_note", {**arguments, "label": "!!!"})
                needed = UploadRequired.model_validate(
                    await client.call_tool("import_note", arguments)
                )
                assert len(needed.uploads) == 1
                target = needed.uploads[0]
                assert target.file_id == "sample-note"
                assert target.method == "PUT"
                assert target.credentials == "omit"
                assert target.url is None
                assert target.path is not None
                assert re.fullmatch(r"/uploads/[0-9a-f]{32}", target.path)
                resumed: JsonObject = {
                    "name": "import_note",
                    "arguments": arguments,
                    "requestState": needed.request_state,
                }
                with pytest.raises(MCPError):
                    await client.rpc("tools/call", resumed)
                # Explicit transfer on the same trusted origin, not inside
                # MCP. Use a separate client with no MCP credentials/cookies.
                async with httpx2.AsyncClient(
                    timeout=5.0, trust_env=False, follow_redirects=False
                ) as upload:
                    assert (
                        await upload.put(origin + target.path, content=b"x" * len(raw))
                    ).status_code == 400
                    assert (await upload.put(origin + target.path, content=raw)).status_code == 204
                with pytest.raises(MCPError):
                    await client.rpc(
                        "tools/call", {**resumed, "arguments": {**arguments, "label": "other"}}
                    )
                result = await client.rpc("tools/call", resumed)
                assert result["structuredContent"] == {
                    "label": "sample note",
                    "bytes": len(raw),
                    "lines": 2,
                }
                assert b"Second line" not in compact_json(result)
                # No replay after the one-shot ticket has been consumed.
                with pytest.raises(MCPError):
                    await client.rpc("tools/call", resumed)


def test_stable_http() -> None:
    anyio.run(stable_round_trip)


def test_preview_http() -> None:
    anyio.run(preview_round_trip)
