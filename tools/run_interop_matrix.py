#!/usr/bin/env python3
"""Exercise every Blitz MCP v2 client against every loopback HTTP server.

The language CLIs are the clients under test; direct HTTP diagnostics are
reported separately, never substituted for a failed client probe. STDIO
smokes cover every CLI-supported child-process pairing. --preview adds the
explicitly isolated experimental tests.
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import http.client
import json
import sys
import tempfile
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from check_conformance import (
    DRAFT_EXTENSIONS,
    CheckFailure,
    canonical_bytes,
    preview_schema,
    require,
    sha256,
    stable_schema,
)
from interop_support import (
    BUILD_TIMEOUT,
    CLI,
    LANGUAGES,
    NS,
    ROOT,
    VERSION,
    RunFailure,
    http_exchange,
    http_server,
    invoke,
    json_object,
    prepare_cli,
    rpc,
)
from measure_surface import compare_listings, schema_catalog

Json = dict[str, Any]
SKILL_URI = "skill://demo/SKILL.md"
NOTE_URI = "mem://samples/notes.txt"
APP_URI = "ui://samples/report.html"
DEMO_FILES = {
    SKILL_URI: b"---\nname: demo\ndescription: Sample notes\n---\n# Demo\n",
    "skill://demo/notes.txt": b"Sample notes",
}
TOOLS = {"echo", "overflow", "confirm", "start_task", "app"}
EXTENSIONS = {NS + name for name in ("skills", "tasks", "ui")}
ECHO = "Sample interop message."
CAPABILITIES = {
    "extensions": {name: {} for name in sorted(EXTENSIONS)},
    "elicitation": {"form": {}},
}


def validate(module: str, name: str, value: Any) -> None:
    schema_catalog().assert_valid(stable_schema(module, name), value)


@dataclass
class Checks:
    """Each group is independently verdict-bearing; no raw IDs or payloads in reports."""

    items: list[Json] = field(default_factory=list)

    def run(self, name: str, action: Callable[[], Any]) -> Any:
        try:
            result = action()
        except (CheckFailure, RunFailure) as error:
            self.items.append({"check": name, "ok": False, "reason": str(error)})
            return None
        except (
            ValueError,
            TypeError,
            KeyError,
            IndexError,
            OSError,
            http.client.HTTPException,
        ):
            self.items.append(
                {"check": name, "ok": False, "reason": "invalid_response"}
            )
            return None
        self.items.append({"check": name, "ok": True})
        return result

    @property
    def ok(self) -> bool:
        return bool(self.items) and all(item["ok"] for item in self.items)


def success(result: Json, expected: Json | None = None) -> None:
    validate("core", "CallToolResult", result)
    require(result.get("isError", False) is False, "tool_error")
    if expected is not None:
        require(
            result.get("structuredContent") == expected, "unexpected_structured_content"
        )


def check_discovery(result: Json, *, preview: bool = False) -> None:
    # The preview CLIs project negotiated draft extensions over the released
    # stateless SDK transport. The stable schema deliberately forbids them.
    # Validate the core and draft fields separately, never accept them in a
    # default discovery response.
    if preview:
        capabilities = result["capabilities"]
        extensions = capabilities["extensions"]
        draft = {
            name: value
            for name, value in extensions.items()
            if name in DRAFT_EXTENSIONS
        }
        schema_catalog().assert_valid(
            preview_schema("core", "Extensions"), draft, experimental=True
        )
        released = {
            name: value
            for name, value in extensions.items()
            if name not in DRAFT_EXTENSIONS
        }
        validate(
            "core",
            "DiscoverResult",
            {**result, "capabilities": {**capabilities, "extensions": released}},
        )
    else:
        validate("core", "DiscoverResult", result)
    require(result["supportedVersions"] == [VERSION], "wrong_protocol")
    capabilities = result["capabilities"]
    extensions = set(capabilities.get("extensions", {}))
    require(EXTENSIONS <= extensions, "missing_stable_extensions")
    require(
        "tools" in capabilities and "resources" in capabilities,
        "missing_core_capabilities",
    )
    require(
        (DRAFT_EXTENSIONS <= extensions)
        if preview
        else not (DRAFT_EXTENSIONS & extensions),
        "incorrect_preview_advertisement",
    )


def resource_content(result: Json, uri: str) -> Json:
    validate("core", "ReadResourceResult", result)
    contents = result["contents"]
    require(len(contents) == 1 and contents[0]["uri"] == uri, "resource_uri_mismatch")
    return contents[0]


def resource_bytes(result: Json, uri: str) -> bytes:
    content = resource_content(result, uri)
    if "text" in content:
        return content["text"].encode("utf-8")
    # Go's FS fixture uses blobs for both text and binary files.
    return base64.b64decode(content["blob"], validate=True)


def demo_skill(result: Json) -> Json:
    validate("skills", "ListSkillsResult", result)
    entries = [entry for entry in result["skills"] if entry["uri"] == SKILL_URI]
    require(len(entries) == 1, "missing_demo_skill")
    return entries[0]


def check_skill_manifest(entry: Json) -> None:
    validate("skills", "Skill", entry)
    require(
        entry["uri"] == SKILL_URI
        and entry["frontmatter"].get("name") == "demo"
        and entry["frontmatter"].get("description") == "Sample notes",
        "skill_frontmatter_mismatch",
    )
    require(isinstance(entry["resources"], list), "expected_static_skill_manifest")
    files = {item["uri"]: item for item in entry["resources"]}
    require(
        len(entry["resources"]) == len(files) and files.keys() == DEMO_FILES.keys(),
        "skill_manifest_incomplete",
    )
    for uri, raw in DEMO_FILES.items():
        require(
            files[uri]["digest"] == sha256(raw) and files[uri]["size"] == len(raw),
            "skill_manifest_mismatch",
        )


def verify_skill_bytes(entry: Json, read: Callable[[str], Json]) -> None:
    check_skill_manifest(entry)
    for item in entry["resources"]:
        raw = resource_bytes(read(item["uri"]), item["uri"])
        require(
            len(raw) == item["size"] and sha256(raw) == item["digest"],
            "skill_file_integrity",
        )


def check_skill_get(entry: Json, result: Json, *, unwrapped: bool = False) -> None:
    # The Go helper returns only the parsed Skill, not the result envelope.
    if not unwrapped:
        validate("skills", "GetSkillResult", result)
        result = result["skill"]
    check_skill_manifest(result)
    require(result == entry, "skill_list_get_drift")


def check_directory(result: Json) -> None:
    validate("skills", "ReadResourceDirectoryResult", result)
    names = [item["uri"] for item in result["resources"]]
    require(
        len(names) == len(DEMO_FILES) and set(names) == DEMO_FILES.keys(),
        "skill_directory_mismatch",
    )


def check_overflow(result: Json, read: Callable[[str], Json]) -> None:
    success(result)
    links = [item for item in result["content"] if item["type"] == "resource_link"]
    require(len(links) == 1, "missing_overflow_link")
    link = links[0]
    require(
        link["mimeType"] == "application/json" and link["size"] > 1024,
        "invalid_overflow_link",
    )
    summary = result["structuredContent"]
    require(
        summary == {"overflow": True, "sizeBytes": link["size"]},
        "invalid_overflow_summary",
    )
    require(len(canonical_bytes(result)) < link["size"], "overflow_not_compact")
    fetched = read(link["uri"])
    require(
        fetched.get("cacheScope") == "private" and fetched.get("ttlMs", 0) > 0,
        "overflow_cache_policy",
    )
    raw = resource_bytes(fetched, link["uri"])
    require(len(raw) == link["size"], "overflow_size_mismatch")
    restored = json_object(raw)
    success(restored, {"text": "Sample report. " * 256})


def check_ui(tool: Json, result: Json, resource: Json) -> None:
    validate("ui", "UiTool", tool)
    require(tool["_meta"]["ui"]["resourceUri"] == APP_URI, "ui_tool_binding")
    content = resource_content(resource, APP_URI)
    validate("ui", "UiResource", content)
    require("Sample report" in content["text"], "ui_fixture_mismatch")
    require(
        all(value == [] for value in content["_meta"]["ui"]["csp"].values()),
        "ui_csp_not_closed",
    )
    success(result, {"count": 1})
    require(
        len(canonical_bytes(result["structuredContent"])) <= 256, "ui_summary_budget"
    )
    require(b"<html" not in canonical_bytes(result).lower(), "ui_html_in_model_result")


def check_notes(result: Json) -> None:
    require(
        resource_bytes(result, NOTE_URI) == b"Sample notes", "resource_content_mismatch"
    )
    require(
        result["cacheScope"] == "public" and result["ttlMs"] > 0, "notes_cache_policy"
    )


def check_task_lifecycle(call: Callable[..., Json]) -> None:
    created = call("tools/call", params={"name": "start_task", "arguments": {}})
    validate("tasks", "CreateTaskResult", created)
    require(created["status"] == "working", "unexpected_task_status")
    task_id = created["taskId"]
    before = call("tasks/get", uri=task_id)
    validate("tasks", "GetTaskResult", before)
    require(
        before["taskId"] == task_id and before["status"] == "working",
        "task_poll_mismatch",
    )
    require(before["createdAt"] == created["createdAt"], "task_identity_changed")
    reply = call("tasks/cancel", uri=task_id)
    validate("tasks", "CancelTaskResult", reply)
    after = call("tasks/get", uri=task_id)
    validate("tasks", "GetTaskResult", after)
    require(
        after["taskId"] == task_id
        and after["createdAt"] == before["createdAt"]
        and after["status"] in ("working", "cancelled"),
        "invalid_task_cancel_state",
    )
    # The common fixture has no cancellation-ack worker. Some SDKs omit the
    # cooperative cancelRequested flag on decode. Require a persisted change,
    # not immediate terminal cancellation.
    updated = dt.datetime.fromisoformat(after["lastUpdatedAt"])
    prior = dt.datetime.fromisoformat(before["lastUpdatedAt"])
    require(
        updated >= prior
        and (
            updated > prior
            or after["status"] == "cancelled"
            or after.get("cancelRequested") is True
        ),
        "task_cancel_not_persisted",
    )


def check_side_documents(endpoint: str) -> None:
    status, card = http_exchange(endpoint, path="/mcp/server-card")
    require(status == 200, "server_card_unavailable")
    validate("discovery", "ServerCard", card)
    require(
        any(
            remote["supportedProtocolVersions"] == [VERSION]
            for remote in card["remotes"]
        ),
        "server_card_protocol",
    )
    status, catalog = http_exchange(endpoint, path="/.well-known/ai-catalog.json")
    require(status == 200, "ai_catalog_unavailable")
    validate("discovery", "AiCatalog", catalog)
    require(
        any(entry.get("data") == card for entry in catalog["entries"]),
        "catalog_card_mismatch",
    )


def check_raw_mrtr(endpoint: str) -> None:
    # Prove the common confirm tool really requests a second round. No actual
    # user approval, browser, URL elicitation or external interaction occurs.
    result = rpc(
        endpoint,
        "tools/call",
        {"name": "confirm", "arguments": {}},
        capabilities=CAPABILITIES,
    )
    validate("mrtr", "InputRequiredResult", result)
    require(
        "choice" in result["inputRequests"] and bool(result["requestState"]),
        "missing_continuation",
    )
    request = result["inputRequests"]["choice"]
    require(request["params"]["message"] == "Confirm sample?", "unexpected_form")
    require(
        request["params"].get("mode", "form") == "form", "unexpected_elicitation_mode"
    )


def server_checks(endpoint: str) -> Checks:
    checks = Checks()
    checks.run(
        "stateless_discovery", lambda: check_discovery(rpc(endpoint, "server/discover"))
    )
    checks.run("server_card_and_ai_catalog", lambda: check_side_documents(endpoint))
    checks.run("mrtr_intermediate", lambda: check_raw_mrtr(endpoint))

    def named_skills() -> None:
        def request(method: str, params: Json | None = None) -> Json:
            return rpc(endpoint, method, params, capabilities=CAPABILITIES)

        entry = demo_skill(request("skills/list"))
        check_skill_get(entry, request("skills/get", {"uri": SKILL_URI}))
        check_directory(request("resources/directory/read", {"uri": "skill://demo/"}))

    checks.run("named_skill_methods_on_wire", named_skills)
    return checks


def pair_checks(client: CLI, server: CLI, endpoint: str, timeout: float) -> Checks:
    checks = Checks()

    def call(method: str, **kwargs: Any) -> Json:
        return json_object(
            invoke(client.http_argv(endpoint, method, **kwargs), timeout=timeout)
        )

    def tool(name: str, arguments: Json | None = None) -> Json:
        return call("tools/call", params={"name": name, "arguments": arguments or {}})

    def read(uri: str) -> Json:
        return call("resources/read", uri=uri)

    def tools() -> list[Json]:
        first = call("tools/list")
        reconnect = call("tools/list")
        require(
            compare_listings(first, reconnect)["ok"], "tool_catalog_drift_or_budget"
        )
        names = {entry["name"] for entry in first["tools"]}
        require(
            TOOLS <= names and "upload_sample" not in names, "unexpected_tool_catalog"
        )
        success(tool("echo", {"text": ECHO}), {"text": ECHO})
        return first["tools"]

    def resources() -> None:
        result = call("resources/list")
        validate("core", "ListResourcesResult", result)
        require(
            any(entry["uri"] == NOTE_URI for entry in result["resources"]),
            "missing_listed_resource",
        )
        check_notes(read(NOTE_URI))

    def skills() -> None:
        entry = demo_skill(call("skills/list"))
        verify_skill_bytes(entry, read)

    def named_skills() -> None:
        entry = demo_skill(call("skills/list"))
        check_skill_get(
            entry, call("skills/get", uri=SKILL_URI), unwrapped=client.language == "go"
        )
        check_directory(call("resources/directory/read", uri="skill://demo/"))

    checks.run("discovery", lambda: check_discovery(call("server/discover")))
    catalog = checks.run("tools_and_reconnect", tools)
    checks.run("resources", resources)
    checks.run(
        "resource_link_overflow",
        lambda: check_overflow(tool("overflow", {"text": ECHO}), read),
    )
    checks.run("skills_list_and_verified_files", skills)
    # SDK 2.4 (TS) and rmcp 3.12 (Rust) do not mirror Mcp-Name for these
    # named extension calls; Python's HTTP gate correctly requires it.
    # List + digest-verified reads above are the common client contract.
    # The named methods are separately verified on every server's wire,
    # and through all CLI pairs that can send the extension header.
    if not (server.language == "python" and client.language in ("ts", "rust")):
        checks.run("skills_get_and_directory", named_skills)
    checks.run(
        "mrtr_confirmation", lambda: success(tool("confirm"), {"confirmed": True})
    )
    checks.run("tasks_create_poll_cancel", lambda: check_task_lifecycle(call))

    def ui() -> None:
        require(catalog is not None, "missing_tool_catalog")
        app = next(entry for entry in catalog if entry["name"] == "app")
        check_ui(app, tool("app"), read(APP_URI))

    checks.run("ui_resource_and_summary", ui)
    return checks


def stdio_check(client: CLI, server: CLI, timeout: float) -> Json:
    command = client.stdio_probe_argv(server)
    if command is None:
        return {
            "client": client.language,
            "server": server.language,
            "status": "unsupported",
            "reason": "self_spawn_only",
        }
    checks = Checks()

    def probe() -> None:
        result = json_object(invoke(command, timeout=timeout))
        if client.language in ("ts", "rust"):
            require(result["protocolVersion"] == VERSION, "wrong_protocol")
            require(TOOLS <= set(result["tools"]), "missing_tools")
            require(result["echo"] == {"text": ECHO}, "echo_mismatch")
            require(SKILL_URI in result["skills"], "missing_demo_skill")
            contents = result["resource"]
            require(
                len(contents) == 1 and contents[0]["uri"] == NOTE_URI,
                "notes_uri_mismatch",
            )
            raw = (
                contents[0]["text"].encode("utf-8")
                if "text" in contents[0]
                else base64.b64decode(contents[0]["blob"], validate=True)
            )
            require(raw == b"Sample notes", "notes_content_mismatch")
        else:
            success(result, {"text": ECHO})

    checks.run("stdio_smoke", probe)
    return {
        "client": client.language,
        "server": server.language,
        "status": "passed" if checks.ok else "failed",
        "checks": checks.items,
    }


def assert_preview_cli_refusal(cli: CLI) -> None:
    try:
        invoke([*cli.argv, "-mode=client", "-transport=stdio", "-preview"], timeout=10)
    except RunFailure as error:
        require(str(error) == "exit_nonzero", "preview_cli_refusal_not_observed")
    else:
        raise CheckFailure("stable_only_cli_accepted_preview")


def preview_native_checks(clis: dict[str, CLI]) -> list[Json]:
    # The TS and Rust interop executables intentionally refuse --preview.
    # Execute their actual experimental APIs through the pinned native tests.
    plans = {
        "ts": [
            (ROOT / "packages/ts", ["node", "--test", "test/conformance.test.mjs"]),
        ],
        "rust": [
            (
                ROOT,
                [
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "blitz-mcp",
                    "--features",
                    "experimental-2027-03-30",
                    "--test",
                    "conformance",
                    "experimental",
                ],
            ),
            (
                ROOT,
                [
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "blitz-client",
                    "--features",
                    "experimental-2027-03-30",
                    "--test",
                    "preview",
                ],
            ),
        ],
        "go": [
            (
                ROOT / "sdk/go",
                [
                    "go",
                    "test",
                    "-mod=readonly",
                    "-count=1",
                    "-run",
                    "TestConformance/experimental-2027-03-30",
                ],
            ),
        ],
        "python": [
            (
                ROOT / "packages/python",
                ["uv", "run", "--locked", "pytest", "-q", "tests/test_preview.py"],
            ),
            (
                ROOT / "packages/python",
                [
                    "uv",
                    "run",
                    "--locked",
                    "pytest",
                    "-q",
                    "tests/test_conformance.py",
                    "-k",
                    "experimental-2027-03-30",
                ],
            ),
        ],
    }
    report = []
    for language, commands in plans.items():
        checks = Checks()
        if language in ("ts", "rust"):
            checks.run(
                "stable_only_cli_refuses_preview",
                lambda language=language: assert_preview_cli_refusal(clis[language]),
            )
        for i, (cwd, argv) in enumerate(commands):
            checks.run(
                f"native_preview_{i + 1}",
                lambda argv=argv, cwd=cwd: invoke(
                    argv, cwd=cwd, timeout=BUILD_TIMEOUT, quiet=True
                ),
            )
        report.append({"language": language, "ok": checks.ok, "checks": checks.items})
    return report


def preview_pair(client: CLI, server: CLI, endpoint: str, timeout: float) -> Json:
    checks = Checks()

    def call(method: str, **kwargs: Any) -> Json:
        return json_object(
            invoke(
                client.http_argv(endpoint, method, preview=True, **kwargs),
                timeout=timeout,
            )
        )

    def events() -> None:
        result = call("events/list")
        schema_catalog().assert_valid(
            preview_schema("events", "ListEventsResult"), result, experimental=True
        )
        require(
            result.get("resultType") == "complete"
            and any(
                item["name"] == "notes.updated" and "poll" in item["delivery"]
                for item in result["events"]
            ),
            "missing_preview_event",
        )
        polled = call("events/poll", params={"name": "notes.updated", "arguments": {}})
        schema_catalog().assert_valid(
            preview_schema("events", "PollEventsResult"), polled, experimental=True
        )
        require(
            polled["resultType"] == "complete" and polled["events"] == [],
            "unexpected_preview_events",
        )
        require(
            polled["hasMore"] is False and polled["truncated"] is False,
            "invalid_event_page",
        )

    def interceptors() -> None:
        result = call("interceptors/list")
        schema_catalog().assert_valid(
            preview_schema("interceptors", "ListInterceptorsResult"),
            result,
            experimental=True,
        )
        require(
            result["resultType"] == "complete" and result["interceptors"] == [],
            "invalid_interceptor_list",
        )

    def filesystem() -> None:
        # The fixture is a virtual in-memory filesystem, not an OS path.
        uri = f"mem://samples/files/{client.language}.txt"
        created = call(
            "resources/write",
            params={
                "uri": uri,
                "ifNoneMatch": "*",
                "contents": {"text": "Sample note", "mimeType": "text/plain"},
            },
        )
        schema_catalog().assert_valid(
            preview_schema("filesystems", "WriteResult"), created, experimental=True
        )
        revision = created["revision"]
        require(
            created["resource"]["uri"] == uri
            and created["changes"][0]["effect"] == "created",
            "preview_create_mismatch",
        )
        stat = call("resources/stat", uri=uri)
        schema_catalog().assert_valid(
            preview_schema("filesystems", "StatResult"), stat, experimental=True
        )
        require(
            stat["resource"]["uri"] == uri
            and stat["revision"] == revision
            and stat["cacheScope"] == "private",
            "preview_revision_mismatch",
        )
        deleted = call("resources/delete", params={"uri": uri, "ifMatch": revision})
        schema_catalog().assert_valid(
            preview_schema("filesystems", "DeleteResult"), deleted, experimental=True
        )
        require(
            deleted["changes"]
            == [{"uri": uri, "effect": "deleted", "previousRevision": revision}],
            "preview_delete_mismatch",
        )

    def upload_plan() -> None:
        params = {
            "name": "upload_sample",
            "arguments": {
                "files": [{"id": "sample", "mimeType": "text/plain", "size": 12}]
            },
        }
        result = call("tools/call", params=params)
        require(
            result["resultType"] == "upload_required" and bool(result["requestState"]),
            "missing_upload_plan",
        )
        # go-sdk's CallToolResult projects the discriminator/state but not
        # novel draft upload targets. The full wire shape is checked below on
        # each server, and by Python's opted-in client. No upload is followed.
        if client.language == "python":
            check_upload_targets(result)

    checks.run(
        "preview_discovery",
        lambda: check_discovery(call("server/discover"), preview=True),
    )
    checks.run("events_list_and_poll", events)
    checks.run("interceptors_list", interceptors)
    checks.run("virtual_filesystem_lifecycle", filesystem)
    checks.run("metadata_only_upload_plan", upload_plan)
    return {
        "client": client.language,
        "server": server.language,
        "ok": checks.ok,
        "checks": checks.items,
    }


def check_upload_targets(result: Json) -> None:
    schema_catalog().assert_valid(
        preview_schema("files", "UploadRequiredResult"), result, experimental=True
    )
    require(
        result["resultType"] == "upload_required"
        and bool(result["requestState"])
        and len(result["uploads"]) == 1,
        "invalid_upload_plan",
    )
    target = result["uploads"][0]
    require(
        target["fileId"] == "sample"
        and target["url"] == "https://example.test/upload"
        and target["method"] == "PUT"
        and target["credentials"] == "omit",
        "unexpected_upload_target",
    )


def preview_server_checks(endpoint: str) -> Checks:
    checks = Checks()

    def gate() -> None:
        # Without the per-request capability, a preview RPC must be refused
        # even when the server itself was explicitly opted in.
        status, response = http_exchange(endpoint, method="events/list")
        require(
            400 <= status < 500
            or (status == 200 and "error" in response and "result" not in response),
            "unnegotiated_preview_request_accepted",
        )

    def upload() -> None:
        result = rpc(
            endpoint,
            "tools/call",
            {
                "name": "upload_sample",
                "arguments": {
                    "files": [{"id": "sample", "mimeType": "text/plain", "size": 12}]
                },
            },
            capabilities={
                "extensions": {name: {} for name in sorted(DRAFT_EXTENSIONS)}
            },
        )
        check_upload_targets(result)

    checks.run("per_request_preview_gate", gate)
    checks.run("wire_upload_targets", upload)
    return checks


def run_matrix(*, preview: bool, timeout: float) -> Json:
    report: Json = {
        "protocolVersion": VERSION,
        "model_calls": 0,
        "builds": [],
        "http_pairs": [],
        "server_diagnostics": [],
        "stdio_pairs": [],
        "preview": {"enabled": preview},
        "coverage_limits": {
            "named_skill_methods": [
                {
                    "client": lang,
                    "server": "python",
                    "reason": "missing_extension_routing_header_in_cli",
                }
                for lang in ("ts", "rust")
            ],
            "preview_live_languages": ["go", "python"],
            "preview_native_only_languages": ["ts", "rust"],
            "go_preview_upload_targets": "wire_and_native_checks",
        },
    }
    with tempfile.TemporaryDirectory(prefix="blitz-interop-") as directory:
        commands: dict[str, CLI] = {}
        for language in LANGUAGES:
            checks = Checks()
            cli = checks.run(
                "build",
                lambda language=language: prepare_cli(language, Path(directory)),
            )
            if cli is not None:
                commands[language] = cli
            report["builds"].append(
                {"language": language, "ok": checks.ok, "checks": checks.items}
            )

        for server in LANGUAGES:
            rows = []
            diag = Checks()
            try:
                if server not in commands:
                    raise RunFailure("server_build_failed")
                with http_server(commands[server], timeout=timeout) as endpoint:
                    diag = server_checks(endpoint)
                    for client in LANGUAGES:
                        if client not in commands:
                            rows.append(
                                {
                                    "client": client,
                                    "server": server,
                                    "ok": False,
                                    "reason": "client_build_failed",
                                }
                            )
                            continue
                        checks = pair_checks(
                            commands[client], commands[server], endpoint, timeout
                        )
                        rows.append(
                            {
                                "client": client,
                                "server": server,
                                "ok": checks.ok,
                                "checks": checks.items,
                            }
                        )
            except RunFailure as error:
                diag.items.append(
                    {"check": "server_lifecycle", "ok": False, "reason": str(error)}
                )
            by_client = {row["client"]: row for row in rows}
            report["http_pairs"].extend(
                by_client.get(
                    client,
                    {
                        "client": client,
                        "server": server,
                        "ok": False,
                        "reason": "server_unavailable",
                    },
                )
                for client in LANGUAGES
            )
            report["server_diagnostics"].append(
                {"server": server, "ok": diag.ok, "checks": diag.items}
            )

        for server in LANGUAGES:
            for client in LANGUAGES:
                if client not in commands or server not in commands:
                    row = {
                        "client": client,
                        "server": server,
                        "status": "failed",
                        "reason": "build_failed",
                    }
                else:
                    row = stdio_check(commands[client], commands[server], timeout)
                report["stdio_pairs"].append(row)

        if preview:
            draft: Json = report["preview"]
            draft.update(
                protocolVersion="2027-03-30",
                wireProtocolVersion=VERSION,
                native=[],
                http_pairs=[],
                server_diagnostics=[],
            )
            if len(commands) == len(LANGUAGES):
                draft["native"] = preview_native_checks(commands)
            for server in ("go", "python"):
                if server not in commands:
                    continue
                checks = Checks()
                try:
                    with http_server(
                        commands[server], preview=True, timeout=timeout
                    ) as endpoint:
                        checks = preview_server_checks(endpoint)
                        for client in ("go", "python"):
                            if client in commands:
                                draft["http_pairs"].append(
                                    preview_pair(
                                        commands[client],
                                        commands[server],
                                        endpoint,
                                        timeout,
                                    )
                                )
                except RunFailure as error:
                    checks.items.append(
                        {"check": "server_lifecycle", "ok": False, "reason": str(error)}
                    )
                draft["server_diagnostics"].append(
                    {"server": server, "ok": checks.ok, "checks": checks.items}
                )

    stable_ok = (
        all(
            row["ok"]
            for row in report["builds"]
            + report["http_pairs"]
            + report["server_diagnostics"]
        )
        and len(report["http_pairs"]) == 16
        and sum(row["status"] == "passed" for row in report["stdio_pairs"]) == 13
        and not any(row["status"] == "failed" for row in report["stdio_pairs"])
    )
    draft = report["preview"]
    draft_ok = not preview or (
        len(draft["native"]) == 4
        and len(draft["http_pairs"]) == 4
        and len(draft["server_diagnostics"]) == 2
        and all(
            row["ok"]
            for row in draft["native"]
            + draft["http_pairs"]
            + draft["server_diagnostics"]
        )
    )
    report["ok"] = stable_ok and draft_ok
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--preview",
        action="store_true",
        help="also run explicit experimental 2027-03-30 coverage",
    )
    parser.add_argument(
        "--timeout", type=float, default=30, help="per probe/startup timeout in seconds"
    )
    args = parser.parse_args(argv)
    if not 0 < args.timeout <= 300:
        parser.error("timeout must be positive and at most 300 seconds")
    report = run_matrix(preview=args.preview, timeout=args.timeout)
    print(json.dumps(report, sort_keys=True, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
