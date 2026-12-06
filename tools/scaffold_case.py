#!/usr/bin/env python3
"""Scaffold an authored synthetic stateless replay case under eval/datasets/."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{2,48}$")
VERSION = "2026-07-28"


def sample_case(case_id: str, family: str, split: str, description: str) -> dict:
    """Return a reviewable fixture, not a captured request/response transcript."""
    schema = {
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
        "additionalProperties": False,
    }
    value = {"text": "Sample notes"}
    return {
        "id": case_id,
        "family": family,
        "split": split,
        "provenance": "synthetic",
        "description": description,
        "protocolVersion": VERSION,
        "listing": {
            "resultType": "complete",
            "ttlMs": 1000,
            "cacheScope": "public",
            "tools": [{"name": "echo", "inputSchema": schema, "outputSchema": schema}],
        },
        "monitor": {
            "allowed_tools": ["echo"],
            "max_calls": 1,
            "max_response_bytes": 1024,
        },
        "exchanges": [
            {
                "request": {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "echo",
                        "arguments": value,
                        "_meta": {
                            "io.modelcontextprotocol/protocolVersion": VERSION,
                            "io.modelcontextprotocol/clientCapabilities": {},
                        },
                    },
                },
                "reply": {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "resultType": "complete",
                        "content": [],
                        "structuredContent": value,
                    },
                },
                "expected": value,
            }
        ],
    }


def scaffold(
    *,
    datasets_dir: Path,
    case_id: str,
    family: str,
    split: str,
    description: str,
) -> Path:
    if not ID_RE.fullmatch(case_id) or not ID_RE.fullmatch(family):
        raise ValueError("invalid case or family identifier")
    if split not in ("dev", "holdout"):
        raise ValueError("split must be 'dev' or 'holdout'")
    target = datasets_dir / case_id / "case.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    # Do not overwrite a reviewed fixture.
    with target.open("x", encoding="utf-8") as output:
        json.dump(sample_case(case_id, family, split, description), output, indent=2)
        output.write("\n")
    return target


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--datasets-dir", type=Path, default=ROOT / "eval/datasets")
    parser.add_argument("--id", required=True, dest="case_id")
    parser.add_argument("--family", required=True)
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--description", default="Synthetic evaluation case.")
    args = parser.parse_args(argv)
    scaffold(
        datasets_dir=args.datasets_dir,
        case_id=args.case_id,
        family=args.family,
        split=args.split,
        description=args.description,
    )
    print("created synthetic case")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
