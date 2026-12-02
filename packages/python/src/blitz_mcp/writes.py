"""Operation identity, canonical fingerprinting, and receipt store matching blitz-core::writes."""

from __future__ import annotations

import hashlib
import re
import struct
import time
from dataclasses import dataclass
from typing import Any

_OP_ID_RE = re.compile(r"^[A-Za-z0-9._:-]{1,128}$")
_DOMAIN_RE = re.compile(r"^[a-z][a-z0-9_.-]{0,63}$")


class WriteError(Exception):
    def __init__(
        self,
        code: str,
        hint: str = "",
        *,
        retryable: bool = False,
        retry_after_ms: int | None = None,
    ) -> None:
        super().__init__(hint or code)
        self.code = code
        self.hint = hint
        self.retryable = retryable
        self.retry_after_ms = retry_after_ms


def parse_operation_id(raw: str) -> str:
    if not isinstance(raw, str) or not _OP_ID_RE.fullmatch(raw):
        raise WriteError(
            "invalid_argument",
            "operation must be 1..=128 ASCII characters from [A-Za-z0-9._:-]",
        )
    return raw


def validate_domain(raw: str) -> str:
    if not isinstance(raw, str) or not _DOMAIN_RE.fullmatch(raw):
        raise WriteError(
            "invalid_argument",
            "domain must be 1..=64 lowercase ASCII characters starting with [a-z]",
        )
    return raw


def operation_fingerprint(
    scope_key: str,
    domain: str | None,
    kind: str,
    target: str,
    canonical_payload: bytes | str,
) -> str:
    h = hashlib.sha256()
    for part in (scope_key, domain or "", kind, target):
        raw = part.encode("utf-8")
        h.update(struct.pack(">Q", len(raw)))
        h.update(raw)
    payload = canonical_payload.encode("utf-8") if isinstance(canonical_payload, str) else canonical_payload
    h.update(struct.pack(">Q", len(payload)))
    h.update(payload)
    return "sha256:" + h.hexdigest()


@dataclass
class ReceiptRecord:
    operation: str
    domain: str | None
    status: str
    recorded_at_ms: int
    fingerprint: str | None = None
    value: Any = None
    error: dict[str, Any] | None = None


class MemoryReceiptStore:
    def __init__(self) -> None:
        self._records: dict[tuple[str, str, str], ReceiptRecord] = {}

    @staticmethod
    def _now_ms() -> int:
        return int(time.time() * 1000)

    def claim(
        self,
        scope_key: str,
        domain: str | None,
        operation: str,
        fingerprint: str,
    ) -> tuple[str, ReceiptRecord | None]:
        key = (scope_key, domain or "", operation)
        existing = self._records.get(key)
        if existing is None:
            self._records[key] = ReceiptRecord(
                operation=operation,
                domain=domain,
                status="pending",
                recorded_at_ms=self._now_ms(),
                fingerprint=fingerprint,
            )
            return "claimed", None
        if existing.fingerprint != fingerprint:
            raise WriteError(
                "operation_conflict",
                "operation ID was already used with different inputs",
            )
        if existing.status == "pending":
            return "in_flight", existing
        if existing.status == "committed":
            return "already_committed", existing
        return "already_aborted", existing

    def commit(
        self,
        scope_key: str,
        domain: str | None,
        operation: str,
        value: Any,
    ) -> ReceiptRecord:
        key = (scope_key, domain or "", operation)
        rec = self._records.get(key)
        if rec is None:
            raise WriteError("backend_error", "missing pending claim")
        if rec.status != "pending":
            return rec
        rec.status = "committed"
        rec.value = value
        rec.recorded_at_ms = self._now_ms()
        return rec

    def abort(
        self,
        scope_key: str,
        domain: str | None,
        operation: str,
        error: dict[str, Any],
    ) -> ReceiptRecord:
        key = (scope_key, domain or "", operation)
        rec = self._records.get(key)
        if rec is None:
            raise WriteError("backend_error", "missing pending claim")
        if rec.status != "pending":
            return rec
        rec.status = "aborted"
        rec.error = error
        rec.recorded_at_ms = self._now_ms()
        return rec

    def get(self, scope_key: str, domain: str | None, operation: str) -> ReceiptRecord:
        rec = self._records.get((scope_key, domain or "", operation))
        if rec is None:
            return ReceiptRecord(
                operation=operation,
                domain=domain,
                status="unknown",
                recorded_at_ms=self._now_ms(),
            )
        return rec
