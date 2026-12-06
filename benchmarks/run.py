#!/usr/bin/env python3
"""Deterministic zero-model-token workload, overflow, and cache comparisons."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator

HERE = Path(__file__).resolve().parent
DATASETS = HERE / "datasets"
sys.path.insert(0, str(HERE.parent / "tools"))

from check_conformance import canonical_bytes, load_json, require, sha256, stable_schema
from measure_surface import compare_listings, listing_result, schema_catalog

Json = dict[str, Any]
BYTES_PER_ESTIMATED_TOKEN = 4  # A fixed heuristic, NOT a provider tokenizer.


def size(value: Any) -> int:
    return len(canonical_bytes(value))


def tokens(byte_count: int) -> int:
    return (byte_count + BYTES_PER_ESTIMATED_TOKEN - 1) // BYTES_PER_ESTIMATED_TOKEN


def object_schema(properties: Json) -> Json:
    # A closed object schema with all fields required, including nested objects.
    return {
        "type": "object",
        "properties": properties,
        "required": list(properties),
        "additionalProperties": False,
    }


def strict_output(schema: Any) -> bool:
    """Check the closed, required-object subset used by the PTC model."""
    if not isinstance(schema, dict):
        return False
    if schema.get("type") == "object":
        props = schema.get("properties", {})
        required = schema.get("required")
        return (
            isinstance(props, dict)
            and schema.get("additionalProperties") is False
            and isinstance(required, list)
            and all(isinstance(name, str) for name in required)
            and len(required) == len(props)
            and set(required) == props.keys()
            and all(strict_output(value) for value in props.values())
        )
    if schema.get("type") == "array":
        return isinstance(schema.get("items"), dict) and strict_output(schema["items"])
    return schema.get("type") in ("string", "integer", "boolean", "number", "null")


def fixture(name: str, datasets: Path = DATASETS) -> Json:
    value = load_json(datasets / name)
    require(isinstance(value, dict), "expected fixture object")
    require(
        value.get("provenance") == "synthetic" and value.get("version") == 1,
        "fixture provenance/version",
    )
    return value


def full_result(value: Json) -> Json:
    return {"resultType": "complete", "content": [], "structuredContent": value}


def measure_context(
    name: str,
    prefix: Json,
    events: list[Json],
    *,
    backend_calls: int,
    backend_bytes: int,
    provider_catalog: Json | None = None,
) -> Json:
    # Count a common abstract prompt representation, including the separator
    # and container overhead, not a hypothetical provider's serialization.
    total = size({"prefix": prefix, "events": events})
    return {
        "paradigm": name,
        "prefix_bytes": size(prefix),
        "interaction_bytes": size(events),
        "context_bytes": total,
        "estimated_context_tokens": tokens(total),
        "backend_tool_calls": backend_calls,
        "backend_result_bytes": backend_bytes,
        "provider_catalog_bytes": size(provider_catalog)
        if provider_catalog is not None
        else None,
    }


def compare_paradigms(
    catalog: Json, workload: Json, skill_text: str, *, codeact: bool
) -> list[Json]:
    """Model five explicit presentations of ONE authored workload.

    Calls and results are fixtures, not execution of generated programs. PTC
    and optional CodeAct aggregate the same backend rows before the model sees
    them; other arms see the full tool results.
    """
    tools = listing_result(catalog)["tools"]
    by_name = {tool["name"]: tool for tool in tools}
    require(len(by_name) == len(tools), "duplicate catalog entry")
    require(
        all(strict_output(tool.get("outputSchema", {})) for tool in tools),
        "PTC requires strict outputSchema",
    )
    require(
        workload.get("provenance") == "synthetic"
        and workload.get("protocolVersion") == "2026-07-28",
        "invalid workload",
    )
    steps = workload["steps"]
    require(
        [step["tool"] for step in steps] == ["list_reports", "get_threshold"],
        "unexpected workflow",
    )
    used = [by_name[name] for name in sorted({step["tool"] for step in steps})]
    results = []
    events = []
    plan = []
    for step in steps:
        descriptor = by_name[step["tool"]]
        require(
            Draft202012Validator(descriptor["inputSchema"]).is_valid(step["arguments"]),
            "invalid synthetic arguments",
        )
        data = step["structuredContent"]
        require(
            Draft202012Validator(descriptor["outputSchema"]).is_valid(data),
            "invalid synthetic result",
        )
        request = {"name": step["tool"], "arguments": step["arguments"]}
        result = full_result(data)
        plan.append(request)
        events.extend([{"call": request}, {"result": result}])
        results.append(data)

    matching = [
        row["name"]
        for row in results[0]["reports"]
        if row["units"] >= results[1]["minimum"]
    ]
    summary = {"matching": matching, "count": len(matching)}
    require(summary == workload["expected"], "workflow answer mismatch")
    backend_bytes = sum(size(full_result(data)) for data in results)
    metrics = {"backend_calls": len(steps), "backend_bytes": backend_bytes}
    question = workload["question"]
    answer = {"answer": summary}
    events = [*events, answer]

    flat_prefix = {"question": question, "tools": tools}
    flat = measure_context("flat_tools", flat_prefix, events, **metrics)

    # Illustrative client/provider deferred loading. The provider's submitted
    # catalog is counted separately; only the search tool is initially visible.
    search_tool = {
        "name": "tool_search",
        "description": "Find tool definitions relevant to a query.",
        "inputSchema": object_schema({"query": {"type": "string"}}),
    }
    deferred = measure_context(
        "client_tool_search",
        {"question": question, "tools": [search_tool]},
        [
            {
                "call": {
                    "name": "tool_search",
                    "arguments": {"query": "reports and minimum units"},
                }
            },
            {"loaded_tools": used},
            *events,
        ],
        provider_catalog={
            "tools": [search_tool, *[{**tool, "defer_loading": True} for tool in tools]]
        },
        **metrics,
    )

    # PTC keeps the catalog resident, including closed output schemas, and
    # sees a deterministic reduction instead of intermediate data. This is
    # a cost model, not an executable code sandbox or provider API request.
    ptc = measure_context(
        "client_ptc_strict_output_schema",
        {
            "question": question,
            "tools": tools,
            "programmatic": "Call typed tools, then reduce the results.",
        },
        [
            {"programmatic_plan": plan, "reduce": "filter names by minimum units"},
            {"result": full_result(summary)},
            answer,
        ],
        **metrics,
    )

    uri = "skill://report-review/SKILL.md"
    raw = skill_text.encode("utf-8")
    entry = {
        "uri": uri,
        "frontmatter": {
            "name": "report-review",
            "description": "Review a synthetic collection against its unit threshold.",
        },
        "resources": [{"uri": uri, "size": len(raw), "digest": sha256(raw)}],
    }
    schema_catalog().assert_valid(stable_schema("skills", "Skill"), entry)
    skills = measure_context(
        "skills_over_mcp",
        {"question": question, "skills": [entry]},
        [
            {"method": "skills/get", "uri": uri},
            {"skill": entry},
            {"method": "resources/read", "uri": uri},
            {"skill_text": skill_text},
            {"loaded_tools": used},
            *events,
        ],
        **metrics,
    )

    if codeact:
        runner = {
            "name": "run_workflow",
            "description": "Run a predefined synthetic read-only workflow and return its summary.",
            "inputSchema": object_schema({"plan": {"type": "string"}}),
        }
        # Account for a compact workflow API description and the plan/answer.
        codeact_row = measure_context(
            "optional_codeact",
            {"question": question, "tools": [runner], "workflow_api": used},
            [
                {"workflow_plan": plan, "reduce": "filter names by minimum units"},
                {"result": full_result(summary)},
                answer,
            ],
            **metrics,
        )
    else:
        codeact_row = {"paradigm": "optional_codeact", "status": "disabled"}
    rows = [flat, deferred, ptc, skills, codeact_row]
    for row in rows:
        if "context_bytes" in row:
            row["context_bytes_saved_vs_flat"] = (
                flat["context_bytes"] - row["context_bytes"]
            )
    return rows


def overflow_case(text: str, repetitions: int, threshold: int) -> Json:
    require(
        type(repetitions) is int and 0 <= repetitions <= 100_000, "invalid repetitions"
    )
    require(type(threshold) is int and threshold >= 0, "invalid threshold")
    original = full_result({"text": text * repetitions})
    raw = canonical_bytes(original)
    spills = len(raw) > threshold
    uri = "mem://samples/overflow/report.json"
    if spills:
        compact = {
            "resultType": "complete",
            "content": [
                {
                    "type": "resource_link",
                    "uri": uri,
                    "name": "Full result",
                    "mimeType": "application/json",
                    "size": len(raw),
                }
            ],
            "structuredContent": {"overflow": True, "sizeBytes": len(raw)},
        }
        read = {
            "resultType": "complete",
            "ttlMs": 1000,
            "cacheScope": "private",
            "contents": [
                {
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": raw.decode("utf-8"),
                }
            ],
        }
        schema_catalog().assert_valid(stable_schema("core", "ReadResourceResult"), read)
        # Include the lazy read request and its complete result if the link is
        # followed. A full model-visible read can cost more than inline.
        followed_bytes = (
            size(compact)
            + size({"method": "resources/read", "params": {"uri": uri}})
            + size(read)
        )
    else:
        compact = original
        followed_bytes = len(raw)
    schema_catalog().assert_valid(stable_schema("core", "CallToolResult"), compact)
    return {
        "overflow": spills,
        "threshold_bytes": threshold,
        "inline_context_bytes": len(raw),
        "initial_context_bytes": size(compact),
        "initial_estimated_tokens": tokens(size(compact)),
        "inline_estimated_tokens": tokens(len(raw)),
        "initial_bytes_saved": len(raw) - size(compact),
        "follow_link_context_bytes": followed_bytes,
        "follow_link_estimated_tokens": tokens(followed_bytes),
    }


def cache_reusable(
    ttl_ms: int, scope: str, age_ms: int, *, same_principal: bool
) -> bool:
    """A response-cache policy model, not a provider prompt-cache hit prediction."""
    require(
        type(ttl_ms) is int
        and 0 <= ttl_ms <= 2**53 - 1
        and scope in ("private", "public"),
        "invalid cache policy",
    )
    require(
        type(age_ms) is int and type(same_principal) is bool, "invalid cache context"
    )
    return 0 <= age_ms < ttl_ms and (scope == "public" or same_principal)


def validate_client_matrix(document: Json) -> None:
    schema = load_json(HERE / "client-matrix.schema.json")
    Draft202012Validator.check_schema(schema)
    require(
        Draft202012Validator(schema).is_valid(document),
        "invalid synthetic client matrix",
    )


def run(*, datasets: Path = DATASETS, codeact: bool = False) -> Json:
    catalog = load_json(datasets / "tools-list.json")
    reconnect = load_json(datasets / "tools-list-reconnect.json")
    prefix = compare_listings(catalog, reconnect)
    require(prefix["ok"], "catalog prefix or policy drift")
    workload = fixture("report-review.json", datasets)
    skill_text = (datasets / "report-review/SKILL.md").read_bytes().decode("utf-8")
    paradigms = compare_paradigms(catalog, workload, skill_text, codeact=codeact)
    overflow = []
    for case in fixture("overflow-cases.json", datasets)["cases"]:
        result = overflow_case(
            case["text"], case["repetitions"], case["thresholdBytes"]
        )
        require(
            result["overflow"] is case["expectOverflow"], "overflow boundary mismatch"
        )
        overflow.append({"id": case["id"], **result})
    cache = []
    for case in fixture("cache-cases.json", datasets)["cases"]:
        reusable = cache_reusable(
            case["ttlMs"],
            case["cacheScope"],
            case["ageMs"],
            same_principal=case["samePrincipal"],
        )
        require(reusable is case["expectedReuse"], "cache policy mismatch")
        cache.append({"id": case["id"], "reusable": reusable})
    matrix = fixture("client-matrix.json", datasets)
    validate_client_matrix(matrix)
    return {
        "provenance": "synthetic",
        "model_calls": 0,
        "actual_model_tokens": 0,
        "bytes_per_estimated_token": BYTES_PER_ESTIMATED_TOKEN,
        "paradigms": paradigms,
        "overflow": overflow,
        "prompt_cache_prefix": prefix,
        "response_cache_cases": cache,
        "client_matrix_valid": True,
        "client_count": len(matrix["clients"]),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--codeact",
        action="store_true",
        help="include the optional hypothetical CodeAct projection",
    )
    args = parser.parse_args()
    try:
        result = run(codeact=args.codeact)
    except (ValueError, KeyError, TypeError, OSError):
        print(json.dumps({"ok": False, "reason": "invalid_benchmark_fixture"}))
        return 1
    print(json.dumps(result, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
