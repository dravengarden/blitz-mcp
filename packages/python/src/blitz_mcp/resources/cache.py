"""SEP-2549 receipt-time caching with authorization-scope and origin isolation."""

from __future__ import annotations

import hashlib
import time
from collections import OrderedDict
from collections.abc import Callable
from dataclasses import dataclass

from blitz_mcp.protocol import (
    INT53,
    CachePolicy,
    CacheScope,
    JsonObject,
    compact_json,
    loads,
    object_value,
)


def monotonic_ms() -> int:
    return time.monotonic_ns() // 1_000_000


def cache_fresh(
    *,
    received_at_ms: int,
    now_ms: int,
    ttl_ms: int,
    cache_scope: CacheScope,
    cached_for: str,
    principal: str,
) -> bool:
    """The TTL endpoint is exclusive and private scope equality is exact."""
    return 0 <= now_ms - received_at_ms < ttl_ms <= INT53 and (
        cache_scope == "public" or (cache_scope == "private" and cached_for == principal)
    )


@dataclass(frozen=True, slots=True)
class CacheKey:
    origin: str
    method: str
    params: bytes


@dataclass(frozen=True, slots=True)
class CacheEntry[T]:
    value: T
    received_at_ms: int
    policy: CachePolicy
    principal: str

    def fresh(self, now_ms: int, principal: str) -> bool:
        return cache_fresh(
            received_at_ms=self.received_at_ms,
            now_ms=now_ms,
            ttl_ms=self.policy.ttl_ms,
            cache_scope=self.policy.cache_scope,
            cached_for=self.principal,
            principal=principal,
        )


class ResponseCache:
    """Bounded event-loop-local cache. Public sharing is an explicit application choice.

    A caller must provide a stable server origin and the entire authorization
    scope (identity, audience, privileges, etc.), not a bare username.
    Stored JSON is detached from mutable objects returned to callers.
    """

    def __init__(
        self,
        *,
        max_entries: int = 256,
        max_bytes: int = 32 << 20,
        share_public: bool = False,
        clock: Callable[[], int] = monotonic_ms,
    ) -> None:
        if max_entries <= 0 or max_bytes <= 0:
            raise ValueError("Invalid cache capacity")
        self._max_entries = max_entries
        self._max_bytes = max_bytes
        self._share_public = share_public
        self._clock = clock
        self._entries: OrderedDict[tuple[CacheKey, str | None], CacheEntry[bytes]] = OrderedDict()
        self._size = 0
        self._generation = 0

    @property
    def generation(self) -> int:
        return self._generation

    @staticmethod
    def key(origin: str, method: str, params: JsonObject) -> CacheKey:
        return CacheKey(origin, method, hashlib.sha256(compact_json(params)).digest())

    def _drop(self, key: tuple[CacheKey, str | None]) -> None:
        if (entry := self._entries.pop(key, None)) is not None:
            self._size -= len(entry.value)

    def get(self, key: CacheKey, principal: str) -> JsonObject | None:
        now = self._clock()
        scopes: tuple[str | None, ...] = (principal, None) if self._share_public else (principal,)
        for scope in scopes:
            cache_key = (key, scope)
            entry = self._entries.get(cache_key)
            if entry is None:
                continue
            if not entry.fresh(now, principal):
                self._drop(cache_key)
                continue
            self._entries.move_to_end(cache_key)
            return object_value(loads(entry.value))
        return None

    def put(
        self,
        key: CacheKey,
        principal: str,
        result: JsonObject,
        *,
        generation: int | None = None,
    ) -> None:
        if generation is not None and generation != self._generation:
            return  # An invalidation raced the in-flight request.
        self._drop((key, principal))
        self._drop((key, None))
        if result.get("resultType") != "complete":
            return
        try:
            policy = CachePolicy.model_validate(
                {
                    "ttlMs": result["ttlMs"],
                    "cacheScope": result["cacheScope"],
                }
            )
        except (ValueError, KeyError):
            return
        if policy.ttl_ms == 0:
            return
        raw = compact_json(result)
        if len(raw) > self._max_bytes:
            return
        scope = None if self._share_public and policy.cache_scope == "public" else principal
        self._entries[key, scope] = CacheEntry(raw, self._clock(), policy, principal)
        self._size += len(raw)
        while len(self._entries) > self._max_entries or self._size > self._max_bytes:
            self._drop(next(iter(self._entries)))

    def invalidate(self, origin: str, *, method: str | None = None) -> None:
        # A single bounded generation is conservative across all concurrent loads.
        self._generation += 1
        for key in list(self._entries):
            if key[0].origin == origin and (method is None or key[0].method == method):
                self._drop(key)
