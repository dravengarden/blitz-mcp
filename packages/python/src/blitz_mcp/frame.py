"""HMAC-SHA256 authenticated frame protocol matching blitz-core::frame."""

from __future__ import annotations

import hashlib
import hmac as _hmac
from dataclasses import dataclass, field
from typing import Any

MAX_FRAME_BYTES = 1 << 20


def mac(secret: bytes, body: bytes) -> bytes:
    return _hmac.new(secret, body, hashlib.sha256).digest()


def constant_time_eq(a: bytes, b: bytes) -> bool:
    return len(a) == len(b) and _hmac.compare_digest(a, b)


def _allowed_from(body: dict[str, Any], role: str) -> bool:
    kind = body.get("type")
    if kind == "call":
        return role == "sandbox"
    return kind in ("chunk", "end", "fail") and role == "host"


@dataclass
class _CallEntry:
    open: bool = True
    next_seq: int = 0
    chunks: list[bytes] = field(default_factory=list)


class Channel:
    """Receiver-side frame state machine for one run generation."""

    def __init__(self, generation: int, host_secret: bytes, sandbox_secret: bytes, max_inflight: int) -> None:
        self.generation = generation
        self._secrets = {"host": host_secret, "sandbox": sandbox_secret}
        self._max_inflight = max_inflight
        self._next_call = 1
        self._calls: dict[int, _CallEntry] = {}
        self.recorded = 0

    @staticmethod
    def check_length(length: int) -> tuple[bool, int | str]:
        if length < 0 or length > MAX_FRAME_BYTES:
            return False, "oversize"
        return True, length

    def _inflight(self) -> int:
        return sum(1 for entry in self._calls.values() if entry.open)

    def open(self) -> tuple[bool, int | str]:
        if self._inflight() >= self._max_inflight:
            return False, "capacity"
        call_id = self._next_call
        self._next_call += 1
        self._calls[call_id] = _CallEntry()
        return True, call_id

    def open_as(self, call_id: int) -> tuple[bool, str | None]:
        if call_id in self._calls or call_id < self._next_call:
            return False, "id_reuse"
        if self._inflight() >= self._max_inflight:
            return False, "capacity"
        self._next_call = call_id + 1
        self._calls[call_id] = _CallEntry()
        return True, None

    def cancel(self, call_id: int) -> bool:
        entry = self._calls.get(call_id)
        if not entry or not entry.open:
            return False
        entry.open = False
        entry.chunks.clear()
        return True

    def disconnect(self) -> None:
        for entry in self._calls.values():
            if entry.open:
                entry.open = False
                entry.chunks.clear()

    def _record(self, refusal: str) -> tuple[bool, str]:
        self.recorded += 1
        return False, refusal

    def deliver(
        self,
        generation: int,
        role: str,
        body: dict[str, Any],
        raw_body: bytes,
        tag: bytes,
    ) -> tuple[bool, Any]:
        secret = self._secrets.get(role)
        if secret is None or not constant_time_eq(mac(secret, raw_body), tag):
            return False, "bad_auth"
        if not _allowed_from(body, role):
            return False, "wrong_role"
        if generation != self.generation:
            return self._record("stale_generation")
        kind = body["type"]
        if kind == "call":
            ok, err = self.open_as(int(body["call"]))
            if not ok:
                return False, err
            return True, {"type": "accepted"}
        call_id = int(body["call"])
        entry = self._calls.get(call_id)
        if entry is None:
            return self._record("unknown_call")
        if not entry.open:
            return self._record("late")
        if kind == "chunk":
            seq = int(body["seq"])
            if seq < entry.next_seq:
                return False, "duplicate"
            if seq > entry.next_seq:
                return False, "out_of_order"
            entry.next_seq += 1
            entry.chunks.append(bytes(body["data"]))
            return True, {"type": "accepted"}
        if kind == "end":
            if int(body["count"]) != entry.next_seq:
                return False, "incomplete"
            entry.open = False
            data = b"".join(entry.chunks)
            entry.chunks.clear()
            return True, {"type": "released", "call": call_id, "data": data}
        if kind == "fail":
            entry.open = False
            entry.chunks.clear()
            return True, {"type": "failed", "call": call_id, "code": str(body["code"])}
        return False, "wrong_role"
