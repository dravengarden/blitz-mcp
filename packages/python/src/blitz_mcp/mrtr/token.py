"""Stateless, HMAC-authenticated continuation state.

Tokens authenticate but do not encrypt claims. Use an opaque authorization
scope identifier, never credentials or sensitive application data, as principal.
"""

from __future__ import annotations

import base64
import binascii
import hmac
import secrets
import time
from collections.abc import Callable

from blitz_mcp.protocol import (
    ContinuationToken,
    Milliseconds,
    NonEmpty,
    PolicyError,
    StrictModel,
    canonical_bytes,
    loads,
    wire,
)


def wall_ms() -> int:
    return time.time_ns() // 1_000_000


class ContinuationClaims(StrictModel):
    principal: NonEmpty
    method: NonEmpty
    name: NonEmpty
    issued_at_ms: Milliseconds
    expires_at_ms: Milliseconds


def verify_claims(
    claims: ContinuationClaims,
    *,
    authenticated: bool,
    principal: str,
    method: str,
    name: str,
    now_ms: int,
) -> None:
    if not authenticated:
        raise PolicyError("invalid_continuation")
    if not claims.issued_at_ms <= now_ms < claims.expires_at_ms:
        raise PolicyError("expired_or_not_yet_valid")
    if (claims.principal, claims.method, claims.name) != (principal, method, name):
        raise PolicyError("binding_mismatch")


def _encode(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def _decode(text: str) -> bytes:
    raw = base64.b64decode(text + "=" * (-len(text) % 4), altchars=b"-_", validate=True)
    if _encode(raw) != text:
        raise ValueError("Noncanonical token encoding")
    return raw


class ContinuationCodec:
    """Authenticate a bounded lifetime and caller/method/tool binding on every round.

    The application owns key rotation and any stronger replay/idempotence policy.
    The same key can be shared by stateless replicas. No implicit key is reused
    between new codec instances.
    """

    def __init__(
        self,
        key: bytes | None = None,
        *,
        max_ttl_ms: int = 300_000,
        clock: Callable[[], int] = wall_ms,
    ) -> None:
        if key is None:
            key = secrets.token_bytes(32)
        if len(key) < 32 or max_ttl_ms <= 0:
            raise ValueError("A 32-byte or longer key and positive maximum TTL are required")
        self._key = key
        self._max_ttl_ms = max_ttl_ms
        self._clock = clock

    def _tag(self, payload: bytes) -> bytes:
        return hmac.digest(self._key, b"blitz-mcp:mrtr:v1\x00" + payload, "sha256")

    def issue(
        self,
        *,
        principal: str,
        method: str,
        name: str,
        ttl_ms: int = 60_000,
    ) -> ContinuationToken:
        now = self._clock()
        if not 0 < ttl_ms <= self._max_ttl_ms:
            raise ValueError("Invalid continuation TTL")
        claims = ContinuationClaims(
            principal=principal,
            method=method,
            name=name,
            issued_at_ms=now,
            expires_at_ms=now + ttl_ms,
        )
        payload = canonical_bytes(wire(claims))
        return ContinuationToken(_encode(payload) + "." + _encode(self._tag(payload)))

    def verify(
        self,
        token: ContinuationToken,
        *,
        principal: str,
        method: str,
        name: str,
    ) -> ContinuationClaims:
        try:
            encoded, signature = token.split(".")
            payload, tag = _decode(encoded), _decode(signature)
            if not hmac.compare_digest(self._tag(payload), tag):
                raise ValueError("Invalid signature")
            claims = ContinuationClaims.model_validate(loads(payload, canonical_subset=True))
            if not 0 < claims.expires_at_ms - claims.issued_at_ms <= self._max_ttl_ms:
                raise ValueError("Invalid continuation lifetime")
        except (ValueError, UnicodeError, binascii.Error) as exc:
            raise PolicyError("invalid_continuation") from exc
        verify_claims(
            claims,
            authenticated=True,
            principal=principal,
            method=method,
            name=name,
            now_ms=self._clock(),
        )
        return claims
