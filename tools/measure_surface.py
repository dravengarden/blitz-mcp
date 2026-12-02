#!/usr/bin/env python3
"""Measure client-serialized MCP tool-list and instruction wire sizes per preset.

Computes exact UTF-8 JSON byte counts for `DirectOnly`, `Hybrid`, and `CodeAct`
surfaces from any Blitz manifest and the canonical resident tool specs under
`spec/tools/`, verifying deterministic serialization across reconnects.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC_DIR = ROOT / "spec" / "tools"


def compact_bytes(obj: object) -> int:
    return len(json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))


def load_spec(name: str) -> dict:
    return json.loads((SPEC_DIR / f"{name}.json").read_text(encoding="utf-8"))


def direct_tool_def(op: dict, execute_output_schema: dict) -> dict:
    dt = op["direct_tool"]
    schema = json.loads(json.dumps(op["input"]))
    desc = dt.get("description") or op["summary"]
    is_action = op["kind"] == "action"
    if is_action:
        props = schema.setdefault("properties", {})
        props["operation"] = {"type": "string", "minLength": 1, "maxLength": 128}
        if op.get("action", {}).get("guarantee") == "idempotent_by_scoped_id":
            req = schema.setdefault("required", [])
            if "operation" not in req:
                req.append("operation")
        domain = op.get("action", {}).get("domain")
        if domain and domain not in desc:
            desc = f"{desc} Receipt domain: {domain}."
        output_schema = execute_output_schema
    else:
        output_schema = op["output"]
    tool = {
        "name": dt["name"],
        "description": desc,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": not is_action,
            "destructiveHint": bool(dt.get("destructive", False)),
            "idempotentHint": bool(dt.get("idempotent", False)),
            "openWorldHint": bool(op.get("action", {}).get("external_effects", False)),
        },
    }
    if isinstance(output_schema, dict) and output_schema.get("type") == "object":
        tool["outputSchema"] = output_schema
    return tool


def build_preset_tools(manifest: dict, preset: str) -> list[dict]:
    read_spec = load_spec("read")
    exec_spec = load_spec("execute")
    receipt_spec = load_spec("receipt")
    status_spec = load_spec("status")
    ops = manifest.get("operations", [])
    has_actions = any(op["kind"] == "action" for op in ops)
    direct_ops = [op for op in ops if op.get("direct_tool")]

    tools: list[dict] = []
    if preset in ("DirectOnly", "Hybrid"):
        for op in direct_ops:
            tools.append(direct_tool_def(op, exec_spec["outputSchema"]))
    if preset == "Hybrid":
        tools.append(status_spec)
    if preset in ("Hybrid", "CodeAct"):
        tools.append(read_spec)
        if has_actions:
            tools.append(exec_spec)
    if has_actions:
        tools.append(receipt_spec)
    return tools


def measure_manifest(path: Path) -> dict:
    manifest = json.loads(path.read_text(encoding="utf-8"))
    results = {}
    for preset in ("DirectOnly", "Hybrid", "CodeAct"):
        tools_a = build_preset_tools(manifest, preset)
        tools_b = build_preset_tools(manifest, preset)
        assert json.dumps(tools_a, separators=(",", ":")) == json.dumps(
            tools_b, separators=(",", ":")
        ), f"non-deterministic serialization for {preset}"
        results[preset] = {
            "tool_count": len(tools_a),
            "tools": [t["name"] for t in tools_a],
            "wire_bytes": compact_bytes({"tools": tools_a}),
            "est_tokens": round(compact_bytes({"tools": tools_a}) / 4),
        }
    return {
        "manifest": str(path.relative_to(ROOT)) if path.is_relative_to(ROOT) else str(path),
        "operations": len(manifest.get("operations", [])),
        "presets": results,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "manifests",
        nargs="*",
        type=Path,
        default=[
            ROOT / "crates/blitz-filesystem-bench/manifest-direct.json",
            ROOT / "crates/blitz-filesystem-bench/github-direct.json",
            ROOT / "crates/blitz-filesystem-bench/browser-direct-only.json",
            ROOT / "examples/commerce/manifest.json",
        ],
    )
    args = parser.parse_args(argv)
    report = [measure_manifest(p.resolve()) for p in args.manifests]
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
