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
import collections
import fcntl
import hashlib
import hmac
import json
import os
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
OWNED_REGISTRY_FILENAME = ".blitz-observe-registry.json"
MAX_CLASSIFY_LINE_BYTES = 1 << 20
MAX_INFLIGHT_REQUESTS = 1024
INFLIGHT_TTL_SECONDS = 300.0
STREAM_CHUNK_BYTES = 16384


def _effective_secret(salt: bytes | None = None) -> bytes:
    if salt is not None:
        return salt
    env_secret = os.environ.get("BLITZ_SESSION_SECRET")
    if env_secret:
        return env_secret.encode("utf-8")
    return _LOCAL_DERIVE_KEY


def opaque_session_id(raw: str | None = None, *, salt: bytes | None = None) -> str:
    """Always derive an opaque local session ID via HMAC-SHA256 (never pass raw input verbatim)."""
    key = _effective_secret(salt)
    if raw:
        digest = hmac.new(key, raw.encode("utf-8"), hashlib.sha256).hexdigest()[:16]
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


def _correlation_key(raw_id: Any) -> str | None:
    """Validate JSON-RPC request ID shape/size and return a fixed-size keyed digest."""
    if isinstance(raw_id, bool):
        return None
    if isinstance(raw_id, str):
        if len(raw_id.encode("utf-8")) > 256:
            return None
        payload = f"s:{raw_id}".encode("utf-8")
    elif isinstance(raw_id, int):
        if raw_id < -(1 << 63) or raw_id > (1 << 63) - 1:
            return None
        payload = f"i:{raw_id}".encode("ascii")
    else:
        return None
    return hmac.new(_effective_secret(), payload, hashlib.sha256).hexdigest()[:24]


def _append_and_verify_owned(sink_path: Path, line_bytes: bytes) -> bool:
    """Create new sinks exclusively (0600) and record `(dev, ino)` ownership in registry.

    If `sink_path` already exists, appends to it ONLY if it is already registered
    with matching `(st_dev, st_ino)` (so an arbitrary pre-existing file can never
    be retroactively marked owned for deletion).
    """
    sink_path.parent.mkdir(parents=True, exist_ok=True)
    reg_path = sink_path.parent / OWNED_REGISTRY_FILENAME
    lock_path = sink_path.parent / f"{OWNED_REGISTRY_FILENAME}.lock"
    with lock_path.open("a+", encoding="utf-8") as lock_fh:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX)
        try:
            entries: dict[str, dict[str, int]] = {}
            if reg_path.is_file() and not reg_path.is_symlink():
                try:
                    data = json.loads(reg_path.read_text(encoding="utf-8"))
                    if isinstance(data, dict) and isinstance(data.get("entries"), dict):
                        for name, meta in data["entries"].items():
                            if (
                                isinstance(name, str)
                                and isinstance(meta, dict)
                                and isinstance(meta.get("dev"), int)
                                and isinstance(meta.get("ino"), int)
                            ):
                                entries[name] = {"dev": meta["dev"], "ino": meta["ino"]}
                except Exception:
                    entries = {}

            created_new = False
            try:
                fd = os.open(
                    sink_path,
                    os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0),
                    0o600,
                )
                created_new = True
            except FileExistsError:
                fd = os.open(
                    sink_path,
                    os.O_WRONLY | os.O_APPEND | getattr(os, "O_NOFOLLOW", 0),
                )
            try:
                st = os.fstat(fd)
                if not created_new:
                    prev = entries.get(sink_path.name)
                    if prev is None or prev["dev"] != st.st_dev or prev["ino"] != st.st_ino:
                        # Existing file was NOT created by blitz_observe; still append
                        # telemetry if writable, but DO NOT register it for deletion.
                        os.write(fd, line_bytes)
                        return True
                os.write(fd, line_bytes)
                if created_new:
                    entries[sink_path.name] = {"dev": st.st_dev, "ino": st.st_ino}
                    tmp = reg_path.with_suffix(f".tmp.{os.getpid()}")
                    tmp.write_text(
                        json.dumps({"schema": "blitz_observe_registry_v2", "entries": entries}),
                        encoding="utf-8",
                    )
                    os.replace(tmp, reg_path)
            finally:
                os.close(fd)
            return True
        finally:
            fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)


def append_telemetry(sink_path: Path | None, record: dict[str, Any]) -> bool:
    """Append one bounded record to JSONL sink and track owned file identity; never raises on I/O errors."""
    if sink_path is None:
        return True
    try:
        line = (json.dumps(record, separators=(",", ":"), ensure_ascii=True) + "\n").encode("utf-8")
        return _append_and_verify_owned(sink_path, line)
    except OSError:
        return False


def _classify_request_metadata(
    req_msg: dict[str, Any],
    *,
    approved_tools: set[str],
    approved_topics: set[str],
) -> tuple[str, str | None, str | None]:
    """Extract ONLY bounded-enum request metadata immediately so raw request payloads are never retained."""
    method = classify_method(req_msg.get("method"))
    tool_bucket: str | None = None
    help_bucket: str | None = None
    if method == "tools/call":
        params = req_msg.get("params") if isinstance(req_msg.get("params"), dict) else {}
        tool_bucket = classify_tool(params.get("name"), approved_tools)
        args = params.get("arguments")
        if tool_bucket == "read" and isinstance(args, dict) and "help" in args and args["help"] is not None:
            help_bucket = classify_help_selector(args["help"], approved_topics)
    return method, tool_bucket, help_bucket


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


def _read_available_chunk(src: Any, size: int) -> bytes:
    """Read at most `size` immediately available bytes without blocking to fill the buffer."""
    read1 = getattr(src, "read1", None)
    if callable(read1):
        return read1(size)
    return src.read(size)


def _stream_lines_bounded(
    src: Any,
    dst: Any,
    on_line: Any,
    *,
    max_classify_bytes: int = MAX_CLASSIFY_LINE_BYTES,
    classify_before_forward: bool = False,
) -> None:
    """Forward raw bytes in bounded chunks while buffering at most `max_classify_bytes` per line.

    When `classify_before_forward=True` (used for stdin requests), non-oversized lines are
    classified before forwarding the terminating newline so fast upstream replies cannot race
    ahead of request correlation; oversized lines stream chunks immediately without buffering.
    """
    buf = bytearray()
    line_bytes = 0
    oversized = False
    while True:
        chunk = _read_available_chunk(src, STREAM_CHUNK_BYTES)
        if not chunk:
            if line_bytes > 0:
                if classify_before_forward and not oversized and buf:
                    on_line(bytes(buf), line_bytes, False)
                    dst.write(buf)
                    dst.flush()
                else:
                    on_line(None if oversized else bytes(buf), line_bytes, oversized)
            break
        if not classify_before_forward:
            # Forward wire bytes FIRST on stdout responses so observation never stalls replies.
            dst.write(chunk)
            dst.flush()
        start = 0
        while start < len(chunk):
            nl = chunk.find(b"\n", start)
            if nl == -1:
                piece = chunk[start:]
                line_bytes += len(piece)
                if not oversized:
                    if len(buf) + len(piece) > max_classify_bytes:
                        oversized = True
                        if classify_before_forward:
                            if buf:
                                dst.write(buf)
                            dst.write(piece)
                            dst.flush()
                        buf.clear()
                    else:
                        buf.extend(piece)
                elif classify_before_forward:
                    dst.write(piece)
                    dst.flush()
                break
            piece = chunk[start : nl + 1]
            line_bytes += len(piece)
            if not oversized:
                if len(buf) + len(piece) > max_classify_bytes:
                    oversized = True
                    if classify_before_forward:
                        if buf:
                            dst.write(buf)
                        dst.write(piece)
                        dst.flush()
                    buf.clear()
                else:
                    buf.extend(piece)
                    if classify_before_forward:
                        on_line(bytes(buf), line_bytes, False)
                        dst.write(buf)
                        dst.flush()
                        buf.clear()
                        line_bytes = 0
                        oversized = False
                        start = nl + 1
                        continue
            elif classify_before_forward:
                dst.write(piece)
                dst.flush()
            on_line(None if oversized else bytes(buf), line_bytes, oversized)
            buf.clear()
            line_bytes = 0
            oversized = False
            start = nl + 1


def wrap_stdio(
    cmd: list[str],
    *,
    sink_path: Path | None,
    session_id: str,
    arm: str,
    approved_tools: set[str],
    approved_topics: set[str],
) -> int:
    """Transparently wrap a stdio MCP server process with bounded streaming and correlation state."""
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        bufsize=0,
    )
    assert proc.stdin is not None and proc.stdout is not None
    # Stores ONLY classified metadata keyed by fixed-size digest:
    # digest -> (method, tool_bucket, help_bucket, req_bytes, t0)
    inflight: collections.OrderedDict[str, tuple[str, str | None, str | None, int, float]] = (
        collections.OrderedDict()
    )
    lock = threading.Lock()
    exporter = BoundedTelemetryExporter(sink_path)

    def _evict_expired(now: float) -> None:
        while inflight:
            oldest_key, oldest_val = next(iter(inflight.items()))
            if now - oldest_val[4] > INFLIGHT_TTL_SECONDS or len(inflight) >= MAX_INFLIGHT_REQUESTS:
                inflight.pop(oldest_key, None)
            else:
                break

    def on_request_line(raw_line: bytes | None, line_bytes: int, oversized: bool) -> None:
        if oversized or raw_line is None:
            return
        try:
            msg = json.loads(raw_line.decode("utf-8"))
            if isinstance(msg, dict) and "id" in msg and "method" in msg:
                key = _correlation_key(msg["id"])
                if key is None:
                    return
                method, tool_bucket, help_bucket = _classify_request_metadata(
                    msg, approved_tools=approved_tools, approved_topics=approved_topics
                )
                now = time.monotonic()
                with lock:
                    _evict_expired(now)
                    inflight[key] = (method, tool_bucket, help_bucket, line_bytes, now)
        except Exception:
            pass

    def on_response_line(raw_line: bytes | None, line_bytes: int, oversized: bool) -> None:
        if oversized or raw_line is None:
            return
        try:
            msg = json.loads(raw_line.decode("utf-8"))
            # Match ONLY JSON-RPC responses (never server-initiated requests with "method").
            if (
                isinstance(msg, dict)
                and "id" in msg
                and "method" not in msg
                and ("result" in msg or "error" in msg)
            ):
                key = _correlation_key(msg["id"])
                if key is None:
                    return
                with lock:
                    started = inflight.pop(key, None)
                if started is not None:
                    method, tool_bucket, help_bucket, req_bytes, t0 = started
                    err_code = classify_error_code(msg)
                    exporter.enqueue(
                        {
                            "schema": "blitz_observe_v1",
                            "ts_ms": int(time.time() * 1000),
                            "session_id": session_id,
                            "arm": arm,
                            "method": method,
                            "tool_bucket": tool_bucket,
                            "help_bucket": help_bucket,
                            "is_error": err_code is not None,
                            "error_code": err_code,
                            "request_bytes": int(req_bytes),
                            "response_bytes": int(line_bytes),
                            "elapsed_ms": round((time.monotonic() - t0) * 1000.0, 3),
                        }
                    )
        except Exception:
            pass

    def pump_stdin() -> None:
        try:
            _stream_lines_bounded(
                sys.stdin.buffer,
                proc.stdin,
                on_request_line,
                classify_before_forward=True,
            )
        except BrokenPipeError:
            pass
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass

    def pump_stdout() -> None:
        try:
            _stream_lines_bounded(proc.stdout, sys.stdout.buffer, on_response_line)
        except BrokenPipeError:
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
