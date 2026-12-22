"""Write measured numbers into the website and README, or check that they match.

Text between `<!-- evidence:NAME -->` and `<!-- /evidence:NAME -->` is generated
from the interop runner's JSON report, the deterministic benchmark and the
conformance corpus, so that a published claim cannot drift from its source.

    python3 tools/run_interop_matrix.py > report.json
    python3 tools/publish_evidence.py --interop report.json [--check]

Without `--interop` only the benchmark and vector sections are processed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "benchmarks"))

import run as benchmark  # noqa: E402

FILES = ("site/index.html", "README.md")
LANGUAGES = {"ts": "TypeScript", "rust": "Rust", "go": "Go", "python": "Python"}
ARMS = {
    "flat_tools": "One tool per function",
    "client_ptc_strict_output_schema": "Programmatic tool calling in the client",
    "skills_over_mcp": "Skills over MCP",
    "client_tool_search": "Tool search in the client",
    "optional_codeact": "CodeAct",
}


def context_bytes() -> dict[str, int]:
    rows = benchmark.run(codeact=True)["paradigms"]
    measured = {row["paradigm"]: row["context_bytes"] for row in rows}
    if set(measured) != set(ARMS):
        raise ValueError("the benchmark arms changed")
    return {name: measured[name] for name in ARMS}


def benchmark_sections() -> dict[str, str]:
    arms = context_bytes()
    flat = arms["flat_tools"]
    chart = []
    table = ["", "| Presentation | Context bytes |", "| --- | ---: |"]
    for name, size in arms.items():
        strong = name == "optional_codeact"
        chart.append(
            f'<div class="bar{" bar-main" if strong else ""}"><span>{ARMS[name]}</span>'
            f'<i style="width:{size / flat * 100:.1f}%"></i><b>{size:,}</b></div>'
        )
        label, value = ARMS[name], f"{size:,}"
        table.append(f"| **{label}** | **{value}** |" if strong else f"| {label} | {value} |")
    vectors = sum(
        len(json.loads(path.read_text(encoding="utf-8"))["vectors"])
        for path in (ROOT / "conformance").glob("*/vectors.json")
        # The published number counts vectors that all four languages run.
        if path.parent.name != "codeact"
    )
    return {
        "chart": "\n" + "\n".join(chart) + "\n",
        "table": "\n".join([*table, ""]),
        "vectors": str(vectors),
    }


def interop_sections(report: dict[str, Any]) -> dict[str, str]:
    if report.get("ok") is not True:
        raise ValueError("the interop report did not pass")
    http = {(row["client"], row["server"]): row for row in report["http_pairs"]}
    stdio = {(row["client"], row["server"]): row for row in report["stdio_pairs"]}
    pairs = {(client, server) for client in LANGUAGES for server in LANGUAGES}
    if set(http) != pairs or set(stdio) != pairs:
        raise ValueError("the interop report is incomplete")
    most = max(len(row["checks"]) for row in http.values())
    rows = []
    for client, name in LANGUAGES.items():
        cells = []
        for server in LANGUAGES:
            passed = len(http[client, server]["checks"])
            over_stdio = stdio[client, server]["status"] == "passed"
            partial = passed < most or not over_stdio
            cells.append(
                f'<td{" class=partial" if partial else ""}>HTTP {passed}/{most}'
                f"<br>stdio {'✓' if over_stdio else '—'}</td>"
            )
        rows.append(f'<tr><th scope="row">{name}</th>{"".join(cells)}</tr>')
    works = sum(row["status"] == "passed" for row in stdio.values())
    return {
        "matrix": "\n" + "\n".join(rows) + "\n",
        "http": f"{len(http)} of {len(pairs)}",
        "stdio": f"{works} of {len(pairs)}",
    }


def render(text: str, sections: dict[str, str]) -> str:
    for name, body in sections.items():
        pattern = rf"(<!-- evidence:{name} -->).*?(<!-- /evidence:{name} -->)"
        text = re.sub(
            pattern, lambda match, body=body: match[1] + body + match[2], text, flags=re.DOTALL
        )
    return text


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--interop", type=Path, help="report of run_interop_matrix.py")
    parser.add_argument("--check", action="store_true", help="fail instead of writing")
    args = parser.parse_args()
    sections = benchmark_sections()
    if args.interop is not None:
        sections |= interop_sections(json.loads(args.interop.read_text(encoding="utf-8")))
    stale = []
    for name in FILES:
        path = ROOT / name
        old = path.read_text(encoding="utf-8")
        new = render(old, sections)
        if new != old:
            stale.append(name)
            if not args.check:
                path.write_text(new, encoding="utf-8")
    print(json.dumps({"ok": not (args.check and stale), "changed": stale}))
    return 1 if args.check and stale else 0


if __name__ == "__main__":
    raise SystemExit(main())
