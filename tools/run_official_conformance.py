#!/usr/bin/env python3
"""Run the pinned official MCP conformance referee against local Blitz fixtures.

The default requirement set is frozen at 2026-07-28 (not legacy or draft).
The CLI's actual exit verdict is propagated; no failures are baselined.
--dry-run performs no installs, builds, file writes, or server launches.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path
from typing import Any

from interop_support import (
    BUILD_TIMEOUT,
    LANGUAGES,
    ROOT,
    VERSION,
    RunFailure,
    http_server,
    invoke,
    prepare_cli,
)

REFEREE_DIR = ROOT / "tools/official-conformance"
REFEREE_PACKAGE = "@modelcontextprotocol/conformance"
# The upstream alpha-numbered referee contains the released requirement set.
# This is a tooling version, not an opt-in to draft MCP behavior.
REFEREE_VERSION = "0.2.0-alpha.12"
REFEREE_BINARY = REFEREE_DIR / "node_modules/.bin/conformance"


def referee_args(endpoint: str, scenario: str | None = None) -> list[str]:
    """Upstream server-mode command options; no expected-failures override."""
    args = ["server", "--url", endpoint]
    if scenario is None:
        args += ["--requirements", VERSION]
    else:
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", scenario):
            raise ValueError("invalid server scenario")
        args += ["--scenario", scenario, "--spec-version", VERSION]
    return args


def dry_plan(languages: tuple[str, ...], scenario: str | None) -> dict[str, Any]:
    return {
        "dry_run": True,
        "protocolVersion": VERSION,
        "referee": f"{REFEREE_PACKAGE}@{REFEREE_VERSION}",
        "runs": [
            {
                "server": language,
                "transport": "streamable-http",
                "argv": [
                    "conformance",
                    *referee_args("http://127.0.0.1:<port>/mcp", scenario),
                ],
            }
            for language in languages
        ],
    }


def install_referee() -> None:
    invoke(
        ["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"],
        cwd=REFEREE_DIR,
        timeout=BUILD_TIMEOUT,
        quiet=True,
    )
    installed = REFEREE_DIR / "node_modules" / REFEREE_PACKAGE / "package.json"
    try:
        version = json.loads(installed.read_text(encoding="utf-8"))["version"]
    except (OSError, ValueError, KeyError):
        raise RunFailure("invalid_referee_install") from None
    if version != REFEREE_VERSION or not REFEREE_BINARY.is_file():
        raise RunFailure("invalid_referee_install")


def run_conformance(
    languages: tuple[str, ...],
    *,
    scenario: str | None,
    results_dir: Path,
    timeout: float,
) -> dict[str, Any]:
    rows = []
    summary: dict[str, Any] = {
        "dry_run": False,
        "protocolVersion": VERSION,
        "referee": f"{REFEREE_PACKAGE}@{REFEREE_VERSION}",
        "runs": rows,
    }
    try:
        install_referee()
    except RunFailure as error:
        summary.update(ok=False, reason=str(error))
        return summary

    with tempfile.TemporaryDirectory(prefix="blitz-official-") as build_dir:
        for language in languages:
            phase = "build"
            try:
                cli = prepare_cli(language, Path(build_dir))
                phase = "startup"
                with http_server(cli) as endpoint:
                    phase = "referee"
                    destination = results_dir / language
                    destination.mkdir(parents=True, exist_ok=True)
                    invoke(
                        [
                            str(REFEREE_BINARY),
                            *referee_args(endpoint, scenario),
                            "--output-dir",
                            str(destination.resolve()),
                        ],
                        cwd=destination,
                        timeout=timeout,
                        quiet=True,
                    )
                rows.append({"server": language, "ok": True})
            except RunFailure as error:
                rows.append(
                    {
                        "server": language,
                        "ok": False,
                        "phase": phase,
                        "reason": str(error),
                    }
                )
            except OSError:
                rows.append(
                    {
                        "server": language,
                        "ok": False,
                        "phase": phase,
                        "reason": "io_error",
                    }
                )
    summary["ok"] = len(rows) == len(languages) and all(row["ok"] for row in rows)
    return summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=("all", *LANGUAGES), default="all")
    parser.add_argument(
        "--scenario",
        help="one upstream server scenario (default: released requirement set)",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        help="preserve upstream result artifacts here (one directory per server)",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=900,
        help="whole referee invocation timeout in seconds",
    )
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    if not 0 < args.timeout <= 3600:
        parser.error("timeout must be positive and at most 3600 seconds")
    languages = LANGUAGES if args.server == "all" else (args.server,)
    try:
        plan = dry_plan(languages, args.scenario)
    except ValueError:
        parser.error("invalid server scenario name")
    if args.dry_run:
        print(json.dumps(plan, sort_keys=True, indent=2))
        return 0
    if args.output_dir is None:
        with tempfile.TemporaryDirectory(prefix="blitz-official-results-") as directory:
            report = run_conformance(
                languages,
                scenario=args.scenario,
                results_dir=Path(directory),
                timeout=args.timeout,
            )
    else:
        report = run_conformance(
            languages,
            scenario=args.scenario,
            results_dir=args.output_dir.resolve(),
            timeout=args.timeout,
        )
    print(json.dumps(report, sort_keys=True, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
