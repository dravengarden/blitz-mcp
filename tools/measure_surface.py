#!/usr/bin/env python3
"""Measure stateless MCP 2026-07-28 tools/list snapshots and enforce a schema byte budget.

Inputs are complete tools/list result objects (or their JSON-RPC response
envelopes). Two independently obtained listings must have identical canonical
tool arrays and cache policy. Nothing is fetched or executed by this tool.
"""

from __future__ import annotations

import argparse
import json
import sys
from functools import lru_cache
from pathlib import Path
from typing import Any

from check_conformance import (
    ROOT,
    CheckFailure,
    SchemaCatalog,
    canonical_bytes,
    embedded_schema_valid,
    load_json,
    require,
    sha256,
    stable_schema,
)

DEFAULT_BUDGET = 64 << 10
DEFAULT_LISTINGS = (
    ROOT / "benchmarks/datasets/tools-list.json",
    ROOT / "benchmarks/datasets/tools-list-reconnect.json",
)


@lru_cache(maxsize=1)
def schema_catalog() -> SchemaCatalog:
    return SchemaCatalog(ROOT / "spec")


def listing_result(document: Any) -> dict[str, Any]:
    if isinstance(document, dict) and document.get("jsonrpc") == "2.0":
        schema_catalog().assert_valid(
            stable_schema("core", "JSONRPCResultResponse"), document
        )
        require("error" not in document, "invalid response")
        document = document.get("result")
    require(isinstance(document, dict), "expected tools/list result")
    schema_catalog().assert_valid(stable_schema("core", "ListToolsResult"), document)
    # A single page cannot represent a complete prefix/budget.
    require("nextCursor" not in document, "incomplete tool catalog")
    return document


def schema_bytes(tools: list[dict[str, Any]]) -> int:
    """Exact UTF-8 canonical bytes of each input/output schema, not descriptions."""
    total = 0
    names: set[str] = set()
    for tool in tools:
        schema_catalog().assert_valid(stable_schema("core", "Tool"), tool)
        require(tool["name"] not in names, "duplicate tool name")
        names.add(tool["name"])
        for field in ("inputSchema", "outputSchema"):
            if field in tool:
                require(
                    embedded_schema_valid(tool[field]), "invalid application schema"
                )
                total += len(canonical_bytes(tool[field]))
    return total


def measure_listing(
    document: Any, schema_budget: int = DEFAULT_BUDGET
) -> dict[str, Any]:
    if type(schema_budget) is not int or schema_budget < 0:
        raise CheckFailure("invalid schema budget")
    result = listing_result(document)
    tools = result["tools"]
    used = schema_bytes(tools)
    names = [tool["name"] for tool in tools]
    # Canonical encoding sorts object keys, NOT array entries. Never silently
    # sort a received catalog: different tool order can change the model prefix.
    prefix = canonical_bytes({"tools": tools})
    return {
        "tool_count": len(tools),
        "schema_bytes": used,
        "schema_budget_bytes": schema_budget,
        "within_budget": used <= schema_budget,
        "ordered": names == sorted(names),
        "prefix_bytes": len(prefix),
        "prefix_sha256": sha256(prefix),
        "result_bytes": len(canonical_bytes(result)),
        "ttlMs": result["ttlMs"],
        "cacheScope": result["cacheScope"],
    }


def compare_listings(
    first: Any, reconnect: Any, schema_budget: int = DEFAULT_BUDGET
) -> dict[str, Any]:
    before = measure_listing(first, schema_budget)
    after = measure_listing(reconnect, schema_budget)
    stable_prefix = before["prefix_sha256"] == after["prefix_sha256"]
    stable_policy = all(before[k] == after[k] for k in ("ttlMs", "cacheScope"))
    return {
        "protocolVersion": "2026-07-28",
        "first": before,
        "reconnect": after,
        "prefix_stable": stable_prefix,
        "cache_policy_stable": stable_policy,
        "ok": (
            stable_prefix
            and stable_policy
            and all(m["ordered"] and m["within_budget"] for m in (before, after))
        ),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "listings", nargs="*", type=Path, help="two complete tools/list snapshots"
    )
    parser.add_argument("--schema-budget-bytes", type=int, default=DEFAULT_BUDGET)
    args = parser.parse_args(argv)
    paths = args.listings or DEFAULT_LISTINGS
    if len(paths) != 2:
        parser.error("provide exactly two independently obtained tools/list snapshots")
    try:
        report = compare_listings(
            *(load_json(p) for p in paths), args.schema_budget_bytes
        )
    except (ValueError, OSError, RecursionError):
        report = {"ok": False, "reason": "invalid_tool_catalog"}
    print(json.dumps(report, sort_keys=True, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
