"""Dual-era (2026-07-28 + 2025-11-25) HTTP JSON-RPC client for Blitz MCP."""

from __future__ import annotations

import json
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any

MCP_LATEST = "2026-07-28"
MCP_LEGACY = "2025-11-25"


@dataclass
class ToolCallReply:
    is_error: bool
    structured_content: Any
    raw: dict[str, Any]


class BlitzClient:
    def __init__(
        self,
        endpoint: str,
        *,
        headers: dict[str, str] | None = None,
        protocol_version: str = MCP_LATEST,
        tool_prefix: str = "",
        timeout_s: float = 30.0,
    ) -> None:
        if not endpoint:
            raise ValueError("BlitzClient requires endpoint")
        self.endpoint = endpoint
        self.headers = dict(headers or {})
        self.protocol_version = protocol_version
        self.tool_prefix = tool_prefix
        self.timeout_s = timeout_s
        self._next_id = 0

    def rpc(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        self._next_id += 1
        p = dict(params or {})
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": self.protocol_version,
            **self.headers,
        }
        if self.protocol_version == MCP_LATEST:
            meta = dict(p.get("_meta") or {})
            meta["io.modelcontextprotocol/protocolVersion"] = MCP_LATEST
            meta["io.modelcontextprotocol/clientCapabilities"] = {}
            p["_meta"] = meta
            headers["Mcp-Method"] = method
            if method == "tools/call" and isinstance(p.get("name"), str):
                headers["Mcp-Name"] = p["name"]
            elif method == "resources/read" and isinstance(p.get("uri"), str):
                headers["Mcp-Name"] = p["uri"]

        body = json.dumps(
            {"jsonrpc": "2.0", "id": self._next_id, "method": method, "params": p}
        ).encode("utf-8")
        req = urllib.request.Request(self.endpoint, data=body, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=self.timeout_s) as resp:
                raw = resp.read().decode("utf-8")
                ctype = resp.headers.get("Content-Type", "")
                if "text/event-stream" in ctype:
                    lines = [l[5:].strip() for l in raw.splitlines() if l.startswith("data:")]
                    parsed = json.loads(lines[-1])
                else:
                    parsed = json.loads(raw)
        except urllib.error.HTTPError as e:
            err_body = e.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"Blitz MCP HTTP {e.code} on {method}: {err_body}") from None
        if "error" in parsed:
            raise RuntimeError(f"JSON-RPC error {parsed['error']}")
        return parsed["result"]

    def call_exact_tool(self, name: str, arguments: dict[str, Any] | None = None) -> ToolCallReply:
        res = self.rpc("tools/call", {"name": name, "arguments": arguments or {}})
        sc = res.get("structuredContent")
        if sc is None and res.get("content"):
            text = res["content"][0].get("text")
            if isinstance(text, str):
                try:
                    sc = json.loads(text)
                except json.JSONDecodeError:
                    sc = text
        return ToolCallReply(is_error=bool(res.get("isError")), structured_content=sc, raw=res)

    def call_tool(self, name: str, arguments: dict[str, Any] | None = None) -> ToolCallReply:
        return self.call_exact_tool(f"{self.tool_prefix}{name}", arguments)

    def list_tools(self) -> dict[str, Any]:
        return self.rpc("tools/list")

    def list_resources(self) -> dict[str, Any]:
        return self.rpc("resources/list")

    def read_resource(self, uri: str) -> dict[str, Any]:
        return self.rpc("resources/read", {"uri": uri})

    def status(self) -> ToolCallReply:
        return self.call_tool("status", {})

    def help(self, topic: str = "index") -> ToolCallReply:
        return self.call_tool("read", {"help": topic})

    def read(self, program: str, *, language: str = "ts", timeout_ms: int | None = None) -> ToolCallReply:
        args: dict[str, Any] = {"program": program, "language": language}
        if timeout_ms is not None:
            args["timeout_ms"] = timeout_ms
        return self.call_tool("read", args)

    def execute_action(
        self,
        *,
        action: str,
        arguments: dict[str, Any] | None = None,
        operation: str | None = None,
    ) -> ToolCallReply:
        args: dict[str, Any] = {
            "action": action,
            "arguments": arguments or {},
        }
        if operation is not None:
            args["operation"] = operation
        return self.call_tool("execute", args)

    def execute_program(
        self,
        *,
        program: str,
        operation: str,
        language: str = "ts",
        timeout_ms: int | None = None,
    ) -> ToolCallReply:
        args: dict[str, Any] = {
            "program": program,
            "operation": operation,
            "language": language,
        }
        if timeout_ms is not None:
            args["timeout_ms"] = timeout_ms
        return self.call_tool("execute", args)

    def receipt(self, operation: str, domain: str | None = None) -> ToolCallReply:
        args: dict[str, Any] = {"operation": operation}
        if domain is not None:
            args["domain"] = domain
        return self.call_tool("receipt", args)
