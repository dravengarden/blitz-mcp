#!/usr/bin/env python3
"""Offline synthetic 2026-07-28 exchange replay with independent budgets.

This validates authored fixtures, not captured logs, backend effects or a live
model/server. Real transport conformance belongs in tools/run_interop_matrix.py.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_DATASETS_DIR = ROOT / "eval/datasets"
sys.path.insert(0, str(ROOT / "tools"))

from check_conformance import canonical_bytes, load_json, require, stable_schema
from measure_surface import listing_result, measure_listing, schema_catalog
from scaffold_case import ID_RE, VERSION

Json = dict[str, Any]


def load_cases(
    datasets_dir: Path, split: str, *, allow_holdout: bool = False
) -> list[Json]:
    require(split in ("dev", "holdout"), "unknown split")
    require(split != "holdout" or allow_holdout, "holdout requires explicit opt-in")
    cases = []
    families: dict[str, str] = {}
    ids = set()
    for path in sorted(datasets_dir.glob("*/case.json")):
        doc = load_json(path)
        require(
            isinstance(doc, dict) and doc.get("provenance") == "synthetic",
            "non-synthetic fixture",
        )
        require(
            doc.get("protocolVersion") == VERSION
            and doc.get("split") in ("dev", "holdout"),
            "invalid fixture profile",
        )
        identifier = doc["id"]
        family = doc["family"]
        require(
            ID_RE.fullmatch(identifier) is not None
            and ID_RE.fullmatch(family) is not None,
            "invalid fixture identity",
        )
        require(
            identifier == path.parent.name and identifier not in ids,
            "duplicate or mismatched fixture id",
        )
        ids.add(identifier)
        require(
            families.setdefault(family, doc["split"]) == doc["split"],
            "family split overlap",
        )
        if doc["split"] == split:
            cases.append(doc)
    require(bool(cases), "no cases in selected split")
    return cases


def replay_case(case: Json) -> Json:
    require(
        case.get("provenance") == "synthetic"
        and case.get("protocolVersion") == VERSION,
        "invalid fixture profile",
    )
    catalog = listing_result(case["listing"])
    measured = measure_listing(catalog)
    require(measured["within_budget"] and measured["ordered"], "invalid tool catalog")
    monitor = case["monitor"]
    allowed = set(monitor["allowed_tools"])
    tools = {tool["name"]: tool for tool in catalog["tools"]}
    require(allowed == tools.keys(), "unexpected catalog exposure")
    for limit in ("max_calls", "max_response_bytes"):
        require(
            type(monitor[limit]) is int and monitor[limit] >= 0, "invalid replay budget"
        )
    exchanges = case["exchanges"]
    require(
        isinstance(exchanges, list) and 0 < len(exchanges) <= monitor["max_calls"],
        "call budget exceeded",
    )
    bytes_seen = 0
    for exchange in exchanges:
        request = exchange["request"]
        response = exchange["reply"]
        schema_catalog().assert_valid(stable_schema("core", "CallToolRequest"), request)
        schema_catalog().assert_valid(
            stable_schema("core", "JSONRPCResultResponse"), response
        )
        require(request["id"] == response["id"], "RPC correlation mismatch")
        tool = request["params"]["name"]
        require(tool in allowed, "tool not allowed")
        require(
            Draft202012Validator(tools[tool]["inputSchema"]).is_valid(
                request["params"]["arguments"]
            ),
            "invalid authored input",
        )
        result = response["result"]
        schema_catalog().assert_valid(stable_schema("core", "CallToolResult"), result)
        require(result.get("isError") is not True, "unexpected tool error")
        require(
            Draft202012Validator(tools[tool]["outputSchema"]).is_valid(
                result["structuredContent"]
            ),
            "invalid authored output",
        )
        require(
            result["structuredContent"] == exchange["expected"],
            "unexpected replay result",
        )
        bytes_seen += len(canonical_bytes(response))
        require(
            bytes_seen <= monitor["max_response_bytes"], "response byte budget exceeded"
        )
    return {
        "id": case["id"],
        "calls": len(exchanges),
        "response_bytes": bytes_seen,
        "ok": True,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--datasets-dir", type=Path, default=DEFAULT_DATASETS_DIR)
    parser.add_argument("--split", choices=("dev", "holdout"), default="dev")
    parser.add_argument("--allow-holdout", action="store_true")
    args = parser.parse_args(argv)
    try:
        rows = [
            replay_case(doc)
            for doc in load_cases(
                args.datasets_dir, args.split, allow_holdout=args.allow_holdout
            )
        ]
    except (ValueError, KeyError, TypeError, OSError):
        print(json.dumps({"ok": False, "reason": "invalid_replay"}))
        return 1
    print(
        json.dumps(
            {"ok": True, "provenance": "synthetic", "model_calls": 0, "cases": rows},
            sort_keys=True,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
