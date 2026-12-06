#!/usr/bin/env python3
"""Observe stateless MCP 2026-07-28 without exporting request or result data.

The stdio wrapper forwards bytes unchanged; HTTP integrations can use the same
per-exchange projector. Telemetry attributes match the closed v2 conformance
profile. Local A/B joins use a separate opaque experiment ID, never a wire
session, request, task, subscription, trace, or user ID. No content, arbitrary
metadata, error strings, resource URIs, continuation state or hashes of them
leave the projector. Numeric byte counts and timing are measurements, not
metric dimensions.
"""

from __future__ import annotations

import argparse
import collections
import fcntl
import hashlib
import hmac
import json
import math
import os
import queue
import re
import stat
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

VERSION = "2026-07-28"
VERSION_META = "io.modelcontextprotocol/protocolVersion"
CAPABILITIES_META = "io.modelcontextprotocol/clientCapabilities"
SCHEMA = "blitz_observe_v2"

# Keep the semantic convention dimensions in sync with the shared profile.
ATTRIBUTE_ENUMS = {
    "mcp.method.name": frozenset(
        {
            "tools/call",
            "tools/list",
            "resources/read",
            "resources/list",
            "server/discover",
            "skills/list",
            "skills/get",
            "tasks/get",
            "tasks/update",
            "tasks/cancel",
            "subscriptions/listen",
            "other",
        }
    ),
    "gen_ai.operation.name": frozenset({"execute_tool", "other"}),
    "gen_ai.tool.name": frozenset({"summarize", "lookup", "other"}),
    "error.type": frozenset(
        {"invalid_argument", "permission_denied", "internal", "other"}
    ),
    "blitz.outcome": frozenset({"ok", "error", "cancelled"}),
}
APPROVED_METHODS = ATTRIBUTE_ENUMS["mcp.method.name"]
# Only trusted local transcript parser configuration may augment these names.
DEFAULT_APPROVED_TOOLS = frozenset({"summarize", "lookup"})
RESULT_TYPES = frozenset({"complete", "input_required", "task", "error", "other"})
ARMS = frozenset({"baseline", "candidate", "direct-only", "hybrid", "codeact", "other"})
TRANSPORTS = frozenset({"stdio", "streamable-http", "other"})
TOOL_BUCKETS = frozenset({"summarize", "lookup", "approved_tool", "unlisted_tool"})
JSONRPC_CODE_MAP = {
    -32700: "invalid_argument",
    -32600: "invalid_argument",
    -32602: "invalid_argument",
    -32603: "internal",
}
LOCAL_ERRORS = ATTRIBUTE_ENUMS["error.type"]

# Without an explicitly supplied local join secret, pseudonyms are confined to
# this process. A public constant must not be used as a key for user IDs.
_LOCAL_DERIVE_KEY = os.urandom(32)
_CORRELATION_KEY = os.urandom(32)
OPAQUE_SESSION_RE = re.compile(r"^sess_[0-9a-f]{32}$")
OWNED_REGISTRY_FILENAME = ".blitz-observe-registry.json"
MAX_CLASSIFY_LINE_BYTES = 1 << 20
MAX_INFLIGHT_REQUESTS = 1024
INFLIGHT_TTL_SECONDS = 300.0
STREAM_CHUNK_BYTES = 16384


def _effective_secret(salt: bytes | None = None) -> bytes:
    if salt is not None:
        if not salt:
            raise ValueError("empty local join key")
        return salt
    env_secret = os.environ.get("BLITZ_SESSION_SECRET")
    return env_secret.encode("utf-8") if env_secret else _LOCAL_DERIVE_KEY


def opaque_session_id(raw: str | None = None, *, salt: bytes | None = None) -> str:
    """Derive a local A/B join pseudonym; never recognize an input as already opaque."""
    if raw is None or raw == "":
        return "sess_" + os.urandom(16).hex()
    digest = hmac.new(
        _effective_secret(salt), raw.encode("utf-8"), hashlib.sha256
    ).hexdigest()
    return "sess_" + digest[:32]


def require_shared_join_key() -> None:
    """Persisted A/B enrollment/joins need the same explicitly configured key."""
    if not os.environ.get("BLITZ_SESSION_SECRET"):
        raise ValueError(
            "configure a local BLITZ_SESSION_SECRET for cross-process A/B joins"
        )


def _enum(value: Any, allowed: frozenset[str], fallback: str = "other") -> str:
    return value if isinstance(value, str) and value in allowed else fallback


def classify_method(method: Any) -> str:
    return _enum(method, APPROVED_METHODS)


def classify_tool(name: Any, approved_tools: set[str] | frozenset[str]) -> str:
    """Trusted local transcript parser allowlist (not an exported metric dimension)."""
    return _enum(name, frozenset(approved_tools), "unlisted_tool")


def redact_attributes(data: dict[str, Any]) -> dict[str, str]:
    """Project arbitrary input onto exactly the bounded conformance attributes."""
    result = {}
    for name, allowed in ATTRIBUTE_ENUMS.items():
        if name in data:
            value = data[name]
            if isinstance(value, str) and value in allowed:
                result[name] = value
            elif "other" in allowed:
                result[name] = "other"
    return result


def classify_error_code(reply: Any) -> str | None:
    """Read only standard RPC/error flags, never arbitrary tool payloads."""
    if not isinstance(reply, dict):
        return None
    if "error" in reply:
        error = reply["error"]
        code = error.get("code") if isinstance(error, dict) else None
        if type(code) is int:
            return JSONRPC_CODE_MAP.get(code, "other")
        return "other"
    result = reply.get("result")
    return (
        "other" if isinstance(result, dict) and result.get("isError") is True else None
    )


def _classify_request(
    req: dict[str, Any], approved_tools: set[str] | frozenset[str]
) -> dict[str, Any]:
    method = classify_method(req.get("method"))
    params = req.get("params")
    params = params if isinstance(params, dict) else {}
    meta = params.get("_meta")
    meta = meta if isinstance(meta, dict) else {}
    stateless = meta.get(VERSION_META) == VERSION and isinstance(
        meta.get(CAPABILITIES_META), dict
    )
    bucket = None
    if method == "tools/call":
        name = params.get("name")
        # Free-form configured names never enter the exported event or attributes.
        if isinstance(name, str) and name in DEFAULT_APPROVED_TOOLS:
            bucket = name
        elif isinstance(name, str) and name in approved_tools:
            bucket = "approved_tool"
        else:
            bucket = "unlisted_tool"
    return {
        "method": method,
        "tool_bucket": bucket,
        "protocolVersion": VERSION if stateless else "other",
    }


def _complete_record(
    metadata: dict[str, Any],
    response: dict[str, Any],
    *,
    local_id: str,
    arm: str,
    transport: str,
    request_bytes: int,
    response_bytes: int,
    elapsed_ms: float,
) -> dict[str, Any]:
    method = metadata["method"]
    bucket = metadata["tool_bucket"]
    error = classify_error_code(response)
    result = response.get("result")
    result_type = (
        _enum(result.get("resultType"), RESULT_TYPES - {"error"})
        if isinstance(result, dict)
        else "other"
    )
    if "error" in response:
        result_type = "error"
    attributes = {
        "mcp.method.name": method,
        "blitz.outcome": "error" if error else "ok",
    }
    if method == "tools/call":
        attributes.update(
            {
                "gen_ai.operation.name": "execute_tool",
                "gen_ai.tool.name": _enum(bucket, ATTRIBUTE_ENUMS["gen_ai.tool.name"]),
            }
        )
    if error:
        attributes["error.type"] = error
    return {
        "schema": SCHEMA,
        "ts_ms": int(time.time() * 1000),
        "session_id": local_id,
        "arm": _enum(arm, ARMS),
        "transport": _enum(transport, TRANSPORTS),
        **metadata,
        "attributes": redact_attributes(attributes),
        "result_type": result_type,
        "is_error": error is not None,
        "error_code": error,
        "request_bytes": request_bytes,
        "response_bytes": response_bytes,
        "elapsed_ms": round(elapsed_ms, 3),
    }


def build_telemetry_record(
    *,
    session_id: str | None = None,
    arm: str = "baseline",
    req_msg: dict[str, Any],
    resp_msg: dict[str, Any],
    request_bytes: int,
    response_bytes: int,
    elapsed_ms: float,
    transport: str = "stdio",
    approved_tools: set[str] | frozenset[str] = DEFAULT_APPROVED_TOOLS,
) -> dict[str, Any]:
    """Observe one completed stateless exchange, including HTTP POST exchanges.

    The optional session_id is a local experiment seed and is always derived;
    it is NOT read from the request metadata or HTTP headers.
    """
    result = _complete_record(
        _classify_request(req_msg, approved_tools),
        resp_msg,
        local_id=opaque_session_id(session_id),
        arm=arm,
        transport=transport,
        request_bytes=request_bytes,
        response_bytes=response_bytes,
        elapsed_ms=elapsed_ms,
    )
    if not valid_record(result):
        raise ValueError("invalid telemetry measurements")
    return result


def _correlation_key(raw_id: Any) -> str | None:
    """Use a process-local bounded HMAC key for in-flight requests, never export it."""
    if isinstance(raw_id, str):
        try:
            encoded = raw_id.encode("utf-8")
        except UnicodeError:
            return None
        if len(encoded) > 256:
            return None
        payload = b"s:" + encoded
    elif type(raw_id) is int and -(1 << 63) <= raw_id < (1 << 63):
        payload = f"i:{raw_id}".encode("ascii")
    else:
        return None
    return hmac.new(_CORRELATION_KEY, payload, hashlib.sha256).hexdigest()


def valid_record(record: dict[str, Any]) -> bool:
    """Fail closed at the sink boundary, even for callers bypassing the projector."""
    if set(record) != {
        "schema",
        "ts_ms",
        "session_id",
        "arm",
        "transport",
        "method",
        "tool_bucket",
        "protocolVersion",
        "attributes",
        "result_type",
        "is_error",
        "error_code",
        "request_bytes",
        "response_bytes",
        "elapsed_ms",
    }:
        return False
    if not (
        record["schema"] == SCHEMA
        and isinstance(record["session_id"], str)
        and OPAQUE_SESSION_RE.fullmatch(record["session_id"])
        and type(record["is_error"]) is bool
    ):
        return False
    rules = {
        "arm": ARMS,
        "transport": TRANSPORTS,
        "method": APPROVED_METHODS,
        "protocolVersion": frozenset({VERSION, "other"}),
        "result_type": RESULT_TYPES,
    }
    for key, options in rules.items():
        if not isinstance(record[key], str) or record[key] not in options:
            return False
    for key, options in (("tool_bucket", TOOL_BUCKETS), ("error_code", LOCAL_ERRORS)):
        if record[key] is not None and (
            not isinstance(record[key], str) or record[key] not in options
        ):
            return False
    if any(
        type(record[k]) is not int or not 0 <= record[k] <= 2**53 - 1
        for k in ("ts_ms", "request_bytes", "response_bytes")
    ):
        return False
    elapsed = record["elapsed_ms"]
    if (
        type(elapsed) not in (int, float)
        or not 0 <= elapsed <= 2**53 - 1
        or not math.isfinite(elapsed)
    ):
        return False
    attrs = record["attributes"]
    return bool(
        isinstance(attrs, dict)
        and attrs == redact_attributes(attrs)
        and attrs.get("mcp.method.name") == record["method"]
        and attrs.get("blitz.outcome") in ("ok", "error", "cancelled")
        and record["is_error"] == (record["error_code"] is not None)
        and record["is_error"] == (attrs["blitz.outcome"] == "error")
        and attrs.get("error.type") == record["error_code"]
    )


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
                except (OSError, ValueError, TypeError, RecursionError):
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
                    os.O_WRONLY
                    | os.O_APPEND
                    | os.O_NONBLOCK
                    | getattr(os, "O_NOFOLLOW", 0),
                )
            try:
                st = os.fstat(fd)
                if not stat.S_ISREG(st.st_mode):
                    return False
                if not created_new:
                    prev = entries.get(sink_path.name)
                    if (
                        prev is None
                        or prev["dev"] != st.st_dev
                        or prev["ino"] != st.st_ino
                    ):
                        # Existing file was not created by this observer.
                        return False
                os.write(fd, line_bytes)
                if created_new:
                    entries[sink_path.name] = {"dev": st.st_dev, "ino": st.st_ino}
                    tmp = reg_path.with_suffix(f".tmp.{os.getpid()}")
                    tmp.write_text(
                        json.dumps(
                            {"schema": "blitz_observe_registry_v2", "entries": entries}
                        ),
                        encoding="utf-8",
                    )
                    os.replace(tmp, reg_path)
            finally:
                os.close(fd)
            return True
        finally:
            fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)


def append_telemetry(sink_path: Path | None, record: dict[str, Any]) -> bool:
    """Append only closed, bounded records to a local sink."""
    if not valid_record(record):
        return False
    if sink_path is None:
        return True
    try:
        line = (
            json.dumps(
                record, separators=(",", ":"), ensure_ascii=True, allow_nan=False
            )
            + "\n"
        ).encode("utf-8")
        return _append_and_verify_owned(sink_path, line)
    except OSError:
        return False


class BoundedTelemetryExporter:
    """Non-blocking bounded-queue exporter so slow/broken sinks never stall MCP forwarding."""

    def __init__(self, sink_path: Path | None, max_queue: int = 1024) -> None:
        if type(max_queue) is not int or not 1 <= max_queue <= 65536:
            raise ValueError("invalid telemetry queue capacity")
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
    session_id: str | None = None,
    arm: str = "baseline",
    approved_tools: set[str] | frozenset[str] = DEFAULT_APPROVED_TOOLS,
) -> int:
    """Transparently wrap a stateless stdio server with bounded request correlation."""
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        bufsize=0,
    )
    assert proc.stdin is not None and proc.stdout is not None
    local_id = opaque_session_id(session_id)
    # Stores only classified request metadata, sizes and elapsed-time origins;
    # the fixed-size digest of each wire request ID never leaves this map.
    inflight: collections.OrderedDict[str, tuple[dict[str, Any], int, float]] = (
        collections.OrderedDict()
    )
    lock = threading.Lock()
    exporter = BoundedTelemetryExporter(sink_path)

    def evict_expired(now: float) -> None:
        while (
            inflight and now - next(iter(inflight.values()))[2] >= INFLIGHT_TTL_SECONDS
        ):
            inflight.popitem(last=False)

    def on_request_line(
        raw_line: bytes | None, line_bytes: int, oversized: bool
    ) -> None:
        if oversized or raw_line is None:
            return
        try:
            msg = json.loads(raw_line)
            if (
                not isinstance(msg, dict)
                or msg.get("jsonrpc") != "2.0"
                or not isinstance(msg.get("method"), str)
            ):
                return
            key = _correlation_key(msg.get("id"))
            if key is None:
                return
            metadata = _classify_request(msg, approved_tools)
            now = time.monotonic()
            with lock:
                evict_expired(now)
                if len(inflight) >= MAX_INFLIGHT_REQUESTS:
                    inflight.popitem(last=False)
                inflight.pop(key, None)
                inflight[key] = (metadata, line_bytes, now)
        except (ValueError, RecursionError, TypeError):
            pass

    def on_response_line(
        raw_line: bytes | None, line_bytes: int, oversized: bool
    ) -> None:
        if oversized or raw_line is None:
            return
        try:
            msg = json.loads(raw_line)
            if (
                not isinstance(msg, dict)
                or msg.get("jsonrpc") != "2.0"
                or "method" in msg
                or not (("result" in msg) ^ ("error" in msg))
            ):
                return
            key = _correlation_key(msg.get("id"))
            if key is None:
                return
            now = time.monotonic()
            with lock:
                evict_expired(now)
                started = inflight.pop(key, None)
            if started is None:
                return
            metadata, req_bytes, t0 = started
            exporter.enqueue(
                _complete_record(
                    metadata,
                    msg,
                    local_id=local_id,
                    arm=arm,
                    transport="stdio",
                    request_bytes=req_bytes,
                    response_bytes=line_bytes,
                    elapsed_ms=(now - t0) * 1000,
                )
            )
        except (ValueError, RecursionError, TypeError):
            pass

    def pump_stdin() -> None:
        try:
            _stream_lines_bounded(
                sys.stdin.buffer,
                proc.stdin,
                on_request_line,
                classify_before_forward=True,
            )
        except (BrokenPipeError, OSError):
            pass
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass

    def pump_stdout() -> None:
        try:
            _stream_lines_bounded(proc.stdout, sys.stdout.buffer, on_response_line)
        except (BrokenPipeError, OSError):
            # A disconnected consumer must not leave a blocked child.
            proc.terminate()

    t_in = threading.Thread(target=pump_stdin, daemon=True)
    t_out = threading.Thread(target=pump_stdout, daemon=True)
    t_in.start()
    t_out.start()
    try:
        t_out.join()
        return proc.wait()
    finally:
        exporter.close()
        proc.stdout.close()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    w = sub.add_parser("wrap", help="Transparently wrap a stateless stdio MCP server")
    w.add_argument(
        "--output", type=Path, default=None, help="Local JSONL telemetry sink path"
    )
    w.add_argument(
        "--session-id",
        default=None,
        help="Optional local A/B seed (always HMAC-derived)",
    )
    w.add_argument("--arm", choices=sorted(ARMS), default="baseline")
    w.add_argument(
        "--approved-tools",
        default="",
        help="Comma-separated trusted names, mapped to an approved_tool bucket",
    )
    w.add_argument("cmd", nargs=argparse.REMAINDER, help="Wrapped MCP command after --")
    args = parser.parse_args(argv)
    cmd = list(args.cmd)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("wrap requires a target command after --")
    if args.session_id:
        try:
            require_shared_join_key()
        except ValueError as error:
            parser.error(str(error))
    approved_tools = set(DEFAULT_APPROVED_TOOLS) | {
        t.strip() for t in args.approved_tools.split(",") if t.strip()
    }
    return wrap_stdio(
        cmd,
        sink_path=args.output,
        session_id=args.session_id,
        arm=args.arm,
        approved_tools=approved_tools,
    )


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
