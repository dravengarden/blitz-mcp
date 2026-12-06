#!/usr/bin/env python3
"""Local allowlisted transcript parsers (Codex, Claude Code, Antigravity) & owned-store retention pruning.

Extracts strictly numeric usage, turn counts, allowlisted tool-call buckets,
and locally derived opaque session IDs from local client transcripts. NEVER
copies prompts, tool arguments, tool outputs, file contents, or free-form
assistant text.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
import time
from collections import Counter
from pathlib import Path
from typing import Any

from blitz_observe import (
    DEFAULT_APPROVED_TOOLS,
    OWNED_REGISTRY_FILENAME,
    classify_tool,
    opaque_session_id,
    require_shared_join_key,
)

SUPPORTED_CLIENTS = ("codex", "claude", "antigravity")
OWNED_LOG_PREFIX = "blitz-observe-"


def _opt_nonneg_int(val: Any) -> int | None:
    if type(val) is int and val >= 0:
        return val
    if type(val) is float and math.isfinite(val) and val >= 0 and val.is_integer():
        return int(val)
    return None


def parse_events(
    events: list[dict[str, Any]],
    *,
    client: str,
    approved_tools: set[str] | None = None,
    session_id_override: str | None = None,
) -> dict[str, Any]:
    """Parse local JSONL transcript events into a zero-content allowlisted summary."""
    if client not in SUPPORTED_CLIENTS:
        raise ValueError(f"unsupported client {client!r}; expected one of {SUPPORTED_CLIENTS}")
    allowed = set(DEFAULT_APPROVED_TOOLS) | set(approved_tools or set())

    raw_session_id: str | None = None
    model_turns = 0
    saw_usage = False
    missing_usage = False
    input_tokens = 0
    cached_input_tokens = 0
    output_tokens = 0
    tool_counts: Counter[str] = Counter()
    tool_errors = 0
    resumed = False

    for ev in events:
        if not isinstance(ev, dict):
            continue
        if raw_session_id is None:
            for k in ("session_id", "sessionId", "thread_id", "conversation_id"):
                if isinstance(ev.get(k), str) and ev[k]:
                    raw_session_id = ev[k]
                    break
        if ev.get("resumed") is True or ev.get("type") == "session.resumed":
            resumed = True

        if client == "codex":
            etype = ev.get("type")
            if etype in ("turn.completed", "response.completed"):
                model_turns += 1
                usage = ev.get("usage") if isinstance(ev.get("usage"), dict) else {}
                inp = _opt_nonneg_int(usage.get("input_tokens") if "input_tokens" in usage else usage.get("inputTokens"))
                out = _opt_nonneg_int(usage.get("output_tokens") if "output_tokens" in usage else usage.get("outputTokens"))
                cached = _opt_nonneg_int(
                    usage.get("cached_input_tokens")
                    if "cached_input_tokens" in usage
                    else usage.get("cachedInputTokens")
                )
                if inp is None or out is None:
                    missing_usage = True
                else:
                    saw_usage = True
                    input_tokens += inp
                    output_tokens += out
                    cached_input_tokens += cached or 0
            elif etype in ("item.completed", "mcp_tool_call"):
                item = ev.get("item") if isinstance(ev.get("item"), dict) else ev
                if item.get("type") in ("mcp_tool_call", "tool_call") or etype == "mcp_tool_call":
                    tool_counts[classify_tool(item.get("tool") or item.get("name"), allowed)] += 1
                    if item.get("status") == "failed" or item.get("is_error") is True:
                        tool_errors += 1

        elif client == "claude":
            etype = ev.get("type")
            if etype == "assistant":
                model_turns += 1
                msg = ev.get("message") if isinstance(ev.get("message"), dict) else {}
                usage = msg.get("usage") if isinstance(msg.get("usage"), dict) else {}
                inp = _opt_nonneg_int(usage.get("input_tokens"))
                out = _opt_nonneg_int(usage.get("output_tokens"))
                cached = _opt_nonneg_int(usage.get("cache_read_input_tokens"))
                if inp is None or out is None:
                    missing_usage = True
                else:
                    saw_usage = True
                    input_tokens += inp
                    output_tokens += out
                    cached_input_tokens += cached or 0
                content = msg.get("content")
                if isinstance(content, list):
                    for block in content:
                        if isinstance(block, dict) and block.get("type") == "tool_use":
                            tool_counts[classify_tool(block.get("name"), allowed)] += 1
            elif etype == "user":
                msg = ev.get("message") if isinstance(ev.get("message"), dict) else {}
                content = msg.get("content")
                if isinstance(content, list):
                    for block in content:
                        if isinstance(block, dict) and block.get("type") == "tool_result" and block.get("is_error"):
                            tool_errors += 1

        elif client == "antigravity":
            kind = ev.get("kind") or ev.get("event")
            if kind in ("model_response", "turn_end"):
                model_turns += 1
                usage = ev.get("usage") if isinstance(ev.get("usage"), dict) else {}
                inp = _opt_nonneg_int(usage.get("input_tokens") if "input_tokens" in usage else usage.get("prompt_tokens"))
                out = _opt_nonneg_int(usage.get("output_tokens") if "output_tokens" in usage else usage.get("completion_tokens"))
                cached = _opt_nonneg_int(usage.get("cached_tokens"))
                if inp is None or out is None:
                    missing_usage = True
                else:
                    saw_usage = True
                    input_tokens += inp
                    output_tokens += out
                    cached_input_tokens += cached or 0
            elif kind in ("tool_call", "mcp_call"):
                tool_counts[classify_tool(ev.get("tool") or ev.get("name"), allowed)] += 1
                if ev.get("is_error") is True or ev.get("status") == "error":
                    tool_errors += 1

    sid = opaque_session_id(session_id_override or raw_session_id)
    usage_complete = saw_usage and not missing_usage

    return {
        "schema": "blitz_transcript_summary_v1",
        "client": client,
        "session_id": sid,
        "resumed": resumed,
        "model_turns": model_turns,
        "usage_missing": not usage_complete,
        "input_tokens": input_tokens if usage_complete else None,
        "cached_input_tokens": cached_input_tokens if usage_complete else None,
        "output_tokens": output_tokens if usage_complete else None,
        "total_tokens": (input_tokens + output_tokens) if usage_complete else None,
        "tool_calls": dict(sorted(tool_counts.items())),
        "tool_errors": tool_errors,
    }


def parse_file(
    path: Path,
    *,
    client: str,
    approved_tools: set[str] | None = None,
    session_id_override: str | None = None,
) -> dict[str, Any]:
    events = [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    return parse_events(
        events,
        client=client,
        approved_tools=approved_tools,
        session_id_override=session_id_override,
    )


def prune_local_logs(directory: Path, *, max_age_days: float) -> int:
    """Delete ONLY telemetry files whose `(st_dev, st_ino)` matches the `blitz_observe` registry.

    Never infers ownership from filenames alone, never deletes replaced or
    unrelated files, never follows symlinks, and never returns raw filenames.
    """
    import fcntl
    import os

    if max_age_days < 0:
        raise ValueError("max_age_days must be non-negative")
    cutoff = time.time() - (max_age_days * 86400.0)
    if not directory.is_dir():
        return 0
    reg_path = directory / OWNED_REGISTRY_FILENAME
    if not reg_path.is_file() or reg_path.is_symlink():
        return 0
    lock_path = directory / f"{OWNED_REGISTRY_FILENAME}.lock"
    removed_count = 0
    with lock_path.open("a+", encoding="utf-8") as lock_fh:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX)
        try:
            data = json.loads(reg_path.read_text(encoding="utf-8"))
            entries = data.get("entries", {}) if isinstance(data, dict) else {}
            if not isinstance(entries, dict):
                return 0
            kept: dict[str, dict[str, int]] = {}
            resolved_dir = directory.resolve()
            for name, meta in entries.items():
                if (
                    not isinstance(name, str)
                    or "/" in name
                    or "\\" in name
                    or name in ("", ".", "..")
                    or not isinstance(meta, dict)
                    or not isinstance(meta.get("dev"), int)
                    or not isinstance(meta.get("ino"), int)
                ):
                    continue
                candidate = directory / name
                if candidate.is_symlink() or not candidate.exists():
                    continue
                if candidate.parent.resolve() != resolved_dir:
                    continue
                st = os.lstat(candidate)
                if st.st_dev != meta["dev"] or st.st_ino != meta["ino"]:
                    # File was moved/replaced by an unrelated file; drop from registry without deleting!
                    continue
                if candidate.is_file() and st.st_mtime < cutoff:
                    candidate.unlink()
                    removed_count += 1
                else:
                    kept[name] = {"dev": meta["dev"], "ino": meta["ino"]}
            tmp = reg_path.with_suffix(f".tmp.{os.getpid()}")
            tmp.write_text(
                json.dumps({"schema": "blitz_observe_registry_v2", "entries": kept}),
                encoding="utf-8",
            )
            os.replace(tmp, reg_path)
        finally:
            fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)
    return removed_count


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("parse", help="Parse one local JSONL transcript into an allowlisted summary")
    p.add_argument("--client", choices=SUPPORTED_CLIENTS, required=True)
    p.add_argument("--approved-tools", default="", help="Comma-separated allowlisted tool names")
    p.add_argument("--session-id", default=None, help="Optional session seed (always locally HMAC-derived)")
    p.add_argument("path", type=Path)

    pr = sub.add_parser("prune", help="Prune owned blitz-observe-*.jsonl files past retention window")
    pr.add_argument("--max-age-days", type=float, default=14.0)
    pr.add_argument("directory", type=Path)

    args = parser.parse_args(argv)
    if args.command == "parse":
        if args.session_id:
            try:
                require_shared_join_key()
            except ValueError as error:
                parser.error(str(error))
        approved = {t.strip() for t in args.approved_tools.split(",") if t.strip()}
        summary = parse_file(
            args.path,
            client=args.client,
            approved_tools=approved,
            session_id_override=args.session_id,
        )
        print(json.dumps(summary, indent=2))
        return 0
    count = prune_local_logs(args.directory, max_age_days=args.max_age_days)
    print(json.dumps({"removed_count": count}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
