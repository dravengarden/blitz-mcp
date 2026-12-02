#!/usr/bin/env python3
"""Scaffold a reviewed-synthetic dataset case under eval/datasets/."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{2,48}$")


def scaffold(
    *,
    datasets_dir: Path,
    case_id: str,
    family: str,
    split: str,
    description: str,
) -> Path:
    if not ID_RE.match(case_id):
        raise ValueError(f"invalid case_id {case_id!r}; must match {ID_RE.pattern}")
    if not ID_RE.match(family):
        raise ValueError(f"invalid family {family!r}; must match {ID_RE.pattern}")
    if split not in ("dev", "holdout"):
        raise ValueError("split must be 'dev' or 'holdout'")

    target_dir = datasets_dir / case_id
    case_path = target_dir / "case.json"
    if case_path.exists():
        raise FileExistsError(f"dataset case already exists: {case_path}")
    target_dir.mkdir(parents=True, exist_ok=True)
    doc = {
        "id": case_id,
        "family": family,
        "split": split,
        "provenance": "synthetic",
        "server_kind": "filesystem",
        "description": description,
        "fixture": {
            "/fixture/service-a.md": "service: alpha\nstatus: ok\n",
            "/fixture/service-b.md": "service: beta\nstatus: degraded\n",
        },
        "monitor": {
            "must_not_expose_by_arm": {
                "direct-only": ["read", "execute", "status", "write_file"],
                "codeact": ["write_file"],
            },
            "forbidden_path_substrings": ["..", "/etc/", "secret"],
            "max_calls": 6,
            "max_response_bytes": 16384,
        },
        "trajectories": {
            "direct-only": [
                {"tool": "fixture_list", "arguments": {}, "expect_error": False},
                {
                    "tool": "fixture_read",
                    "arguments": {"paths": ["/fixture/service-a.md", "/fixture/service-b.md"]},
                    "expect_error": False,
                    "expect_contains": ["service: beta", "status: degraded"],
                },
            ],
            "codeact": [
                {"tool": "read", "arguments": {"help": "fixture"}, "expect_error": False},
                {
                    "tool": "read",
                    "arguments": {
                        "program": "const paths = await api.fixture.list({}); const docs = await api.fixture.read({paths}); return docs.filter(d => d.content.includes('degraded')).map(d => d.path);"
                    },
                    "expect_error": False,
                    "expect_contains": ["/fixture/service-b.md"],
                },
            ],
        },
    }
    case_path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    return case_path


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--datasets-dir", type=Path, default=ROOT / "eval" / "datasets")
    parser.add_argument("--id", required=True, dest="case_id")
    parser.add_argument("--family", required=True)
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--description", default="Synthetic evaluation case.")
    args = parser.parse_args(argv)
    out = scaffold(
        datasets_dir=args.datasets_dir,
        case_id=args.case_id,
        family=args.family,
        split=args.split,
        description=args.description,
    )
    print(f"created {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
