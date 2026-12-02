#!/usr/bin/env python3
"""Privacy-safe bounded-enum MCP telemetry and transparent stdio observer.

Proxies newline-delimited JSON-RPC 2.0 MCP traffic (`blitz_observe.py wrap`)
while emitting strictly bounded-enum telemetry records via a non-blocking
bounded background exporter. All untrusted / free-form fields (arguments,
search terms, unapproved tool names, error messages, paths, and raw session IDs)
are hashed or dropped before export so observation can neither leak secrets nor
block MCP response forwarding.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import queue
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path
from typing import Any

APPROVED_METHODS = {
    "initialize",
    "server/discover",
    "tools/list",
    "tools/call",
    "resources/list",
    "resources/read",
    "ping",
    "notifications/initialized",
}

DEFAULT_APPROVED_TOOLS = {"status", "read", "execute", "receipt"}

APPROVED_ERROR_CODES = {
    "invalid_argument",
    "invalid_help",
    "permission_denied",
    "not_found",
    "deadline_exceeded",
    "result_too_large",
    "capacity",
    "confirmation_required",
    "operation_conflict",
    "outcome_unknown",
    "runtime_unavailable",
    "unsupported_in_era",
    "backend_error",
    "duplicate_key",
    "lone_surrogate",
    "negative_zero",
    "not_int53",
    "not_decimal_string",
    "rpc_parse_error",
    "rpc_invalid_request",
    "rpc_method_not_found",
    "rpc_invalid_params",
    "rpc_internal_error",
}

JSONRPC_CODE_MAP = {
    -32700: "rpc_parse_error",
    -32600: "rpc_invalid_request",
    -32601: "rpc_method_not_found",
    -32602: "rpc_invalid_params",
    -32603: "rpc_internal_error",
}

_LOCAL_DERIVE_KEY = b"blitz-observe-local-session-v1"


def opaque_session_id(raw: str | None = None, *, salt: bytes = _LOCAL_DERIVE_KEY) -> str:
    """Always derive an opaque local session ID via HMAC-SHA256 (never pass raw input verbatim)."""
    if raw:
        digest = hmac.new(salt, raw.encode("utf-8"), hashlib.sha256).hexdigest()[:16]
        return f"sess_{digest}"
    return f"sess_{uuid.uuid4().hex[:16]}"


def classify_method(method: Any) -> str:
    if isinstance(method, str) and method in APPROVED_METHODS:
        return method
    return "other"


def classify_tool(name: Any, approved_tools: set[str]) -> str:
    if isinstance(name, str) and name in approved_tools:
        return name
    return "unlisted_tool"


def classify_help_selector(selector: Any, approved_topics: set[str]) -> str:
    """Map help selectors to bounded buckets; NEVER log search terms or unknown strings."""
    if not isinstance(selector, str) or not selector:
        return "invalid_selector"
    if selector == "index":
        return "index"
    if selector in ("all", "sdk"):
        return "sdk"
    if selector.startswith("search:"):
        return "search"
    if "," in selector:
        return "batch"
    topic = selector.split(".", 1)[0]
    if topic in approved_topics:
        return f"approved_topic:{topic}"
    return "unlisted_selector"


def classify_error_code(reply: Any) -> str | None:
    """Extract only an allowlisted error code enum; safely type-checks untrusted payloads."""
    if not isinstance(reply, dict):
        return None
    err_obj = reply.get("error")
    if isinstance(err_obj, dict):
        data = err_obj.get("data")
        if isinstance(data, dict):
            code = data.get("code")
            if isinstance(code, str) and code in APPROVED_ERROR_CODES:
                return code
        rpc_code = err_obj.get("code")
        if isinstance(rpc_code, int) and not isinstance(rpc_code, bool) and rpc_code in JSONRPC_CODE_MAP:
            return JSONRPC_CODE_MAP[rpc_code]
        return "other_error"
    result = reply.get("result")
    if not isinstance(result, dict):
        return None
    sc = result.get("structuredContent")
    if isinstance(sc, dict):
        err = sc.get("error")
        if isinstance(err, dict):
            code = err.get("code")
            if isinstance(code, str) and code in APPROVED_ERROR_CODES:
                return code
            return "other_error"
        outcome = sc.get("outcome")
        if outcome in ("rejected", "unknown"):
            return "outcome_unknown" if outcome == "unknown" else "other_error"
    if result.get("isError"):
        return "other_error"
    return None


def build_telemetry_record(
    *,
    session_id: str,
    arm: str,
    req_msg: dict[str, Any],
    resp_msg: dict[str, Any],
    request_bytes: int,
    response_bytes: int,
    elapsed_ms: float,
    approved_tools: set[str],
    approved_topics: set[str],
) -> dict[str, Any]:
    """Construct one strictly bounded-enum telemetry event."""
    method = classify_method(req_msg.get("method"))
    params = req_msg.get("params") if isinstance(req_msg.get("params"), dict) else {}
    tool_bucket: str | None = None
    help_bucket: str | None = None
    if method == "tools/call":
        tool_name = params.get("name")
        tool_bucket = classify_tool(tool_name, approved_tools)
        args = params.get("arguments")
        if tool_bucket == "read" and isinstance(args, dict) and "help" in args and args["help"] is not None:
            help_bucket = classify_help_selector(args["help"], approved_topics)
    err_code = classify_error_code(resp_msg)
    return {
        "schema": "blitz_observe_v1",
        "ts_ms": int(time.time() * 1000),
        "session_id": session_id,
        "arm": arm,
        "method": method,
        "tool_bucket": tool_bucket,
        "help_bucket": help_bucket,
        "is_error": err_code is not None,
        "error_code": err_code,
        "request_bytes": int(request_bytes),
        "response_bytes": int(response_bytes),
        "elapsed_ms": round(elapsed_ms, 3),
    }


def append_telemetry(sink_path: Path | None, record: dict[str, Any]) -> bool:
    """Append one bounded record to JSONL sink; never raises on I/O errors."""
    if sink_path is None:
        return True
    try:
        sink_path.parent.mkdir(parents=True, exist_ok=True)
        with sink_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(record, separators=(",", ":"), ensure_ascii=True) + "\n")
        return True
    except OSError:
        return False


class BoundedTelemetryExporter:
    """Non-blocking bounded-queue exporter so slow/broken sinks never stall MCP forwarding."""

    def __init__(self, sink_path: Path | None, max_queue: int = 1024) -> None:
        self.sink_path = sink_path
        self.queue: queue.Queue[dict[str, Any] | None] = queue.Queue(maxsize=max_queue)
        self.dropped = 0
        self._thread: threading.Thread | None = None
        if sink_path is not None:
            self._thread = threading.Thread(target=self._worker, daemon=True)
            self._thread.start()

    def _worker(self) -> None:
        while True:
            item = self.queue.get()
            if item is None:
                return
            if not append_telemetry(self.sink_path, item):
                self.dropped += 1

    def enqueue(self, record: dict[str, Any]) -> None:
        if self.sink_path is None:
            return
        try:
            self.queue.put_nowait(record)
        except queue.Full:
            self.dropped += 1

    def close(self) -> None:
        if self._thread is None:
            return
        try:
            self.queue.put(None, timeout=1.0)
        except queue.Full:
            pass
        self._thread.join(timeout=2.0)


def wrap_stdio(
    cmd: list[str],
    *,
    sink_path: Path | None,
    session_id: str,
    arm: str,
    approved_tools: set[str],
    approved_topics: set[str],
) -> int:
    """Transparently wrap a stdio MCP server process without ever blocking response forwarding."""
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        bufsize=0,
    )
    assert proc.stdin is not None and proc.stdout is not None
    inflight: dict[str, tuple[dict[str, Any], int, float]] = {}
    lock = threading.Lock()
    exporter = BoundedTelemetryExporter(sink_path)

    def pump_stdin() -> None:
        try:
            for raw_line in sys.stdin.buffer:
                try:
                    msg = json.loads(raw_line.decode("utf-8"))
                    if isinstance(msg, dict) and "id" in msg and msg["id"] is not None:
                        key = json.dumps(msg["id"], separators=(",", ":"))
                        with lock:
                            inflight[key] = (msg, len(raw_line), time.monotonic())
                except Exception:
                    pass
                proc.stdin.write(raw_line)
                proc.stdin.flush()
        except BrokenPipeError:
            pass
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass

    def pump_stdout() -> None:
        for raw_line in proc.stdout:
            # Always forward MCP wire output first; observation never blocks or aborts forwarding.
            sys.stdout.buffer.write(raw_line)
            sys.stdout.buffer.flush()
            try:
                msg = json.loads(raw_line.decode("utf-8"))
                if isinstance(msg, dict) and "id" in msg and msg["id"] is not None:
                    key = json.dumps(msg["id"], separators=(",", ":"))
                    with lock:
                        started = inflight.pop(key, None)
                    if started is not None:
                        req_msg, req_bytes, t0 = started
                        rec = build_telemetry_record(
                            session_id=session_id,
                            arm=arm,
                            req_msg=req_msg,
                            resp_msg=msg,
                            request_bytes=req_bytes,
                            response_bytes=len(raw_line),
                            elapsed_ms=(time.monotonic() - t0) * 1000.0,
                            approved_tools=approved_tools,
                            approved_topics=approved_topics,
                        )
                        exporter.enqueue(rec)
            except Exception:
                pass

    t_in = threading.Thread(target=pump_stdin, daemon=True)
    t_out = threading.Thread(target=pump_stdout, daemon=True)
    t_in.start()
    t_out.start()
    t_out.join()
    rc = proc.wait()
    exporter.close()
    return rc


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    w = sub.add_parser("wrap", help="Transparently wrap a stdio MCP server")
    w.add_argument("--output", type=Path, default=None, help="Local JSONL telemetry sink path")
    w.add_argument("--session-id", default=None, help="Optional session seed (always locally HMAC-derived)")
    w.add_argument("--arm", default="baseline", help="Experiment arm tag (bounded token)")
    w.add_argument("--approved-tools", default="", help="Comma-separated allowlisted tool names")
    w.add_argument("--approved-topics", default="", help="Comma-separated allowlisted help topics")
    w.add_argument("cmd", nargs=argparse.REMAINDER, help="Wrapped MCP command after --")
    args = parser.parse_args(argv)

    cmd = list(args.cmd)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("wrap requires a target command after --")

    approved_tools = set(DEFAULT_APPROVED_TOOLS) | {
        t.strip() for t in args.approved_tools.split(",") if t.strip()
    }
    approved_topics = {t.strip() for t in args.approved_topics.split(",") if t.strip()}
    arm = args.arm if args.arm in {"baseline", "candidate", "direct-only", "hybrid", "codeact"} else "other"
    sid = opaque_session_id(args.session_id)
    return wrap_stdio(
        cmd,
        sink_path=args.output,
        session_id=sid,
        arm=arm,
        approved_tools=approved_tools,
        approved_topics=approved_topics,
    )


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
