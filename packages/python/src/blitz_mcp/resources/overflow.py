"""Automatic tool-result overflow with principal-bound, bounded TTL storage."""

from __future__ import annotations

import uuid
from collections.abc import Callable
from dataclasses import dataclass
from typing import Protocol

import anyio

from blitz_mcp.protocol import (
    CachePolicy,
    JsonObject,
    PolicyError,
    RequestContext,
    ResourceUri,
    compact_json,
    tool_result,
    wire,
)

from .cache import monotonic_ms
from .router import ResourceContent


@dataclass(frozen=True, slots=True)
class OverflowItem:
    uri: ResourceUri
    payload: bytes
    principal: str
    expires_at_ms: int


class OverflowStore(Protocol):
    async def put(self, payload: bytes, *, principal: str, ttl_ms: int) -> ResourceUri: ...

    async def read(self, uri: ResourceUri, *, principal: str) -> tuple[bytes, int]: ...


class MemoryOverflowStore:
    """In-memory implementation with lazy expiry and a hard aggregate capacity."""

    def __init__(
        self,
        *,
        max_bytes: int = 64 << 20,
        max_entries: int = 1024,
        uri_factory: Callable[[], ResourceUri] | None = None,
        clock: Callable[[], int] = monotonic_ms,
    ) -> None:
        if max_bytes <= 0 or max_entries <= 0:
            raise ValueError("Invalid overflow capacity")
        self._max_bytes = max_bytes
        self._max_entries = max_entries
        self._uri_factory = uri_factory or (
            lambda: ResourceUri("mem://overflow/" + uuid.uuid4().hex)
        )
        self._clock = clock
        self._items: dict[ResourceUri, OverflowItem] = {}
        self._lock = anyio.Lock()
        self._size = 0

    def _expire(self, now_ms: int) -> None:
        for uri, item in list(self._items.items()):
            if item.expires_at_ms <= now_ms:
                del self._items[uri]
                self._size -= len(item.payload)

    async def put(self, payload: bytes, *, principal: str, ttl_ms: int) -> ResourceUri:
        if ttl_ms <= 0 or not principal:
            raise ValueError("Overflow requires a positive TTL and an authorization scope")
        async with self._lock:
            now = self._clock()
            self._expire(now)
            if self._size + len(payload) > self._max_bytes or len(self._items) >= self._max_entries:
                raise PolicyError("overflow_capacity")
            uri = self._uri_factory()
            if uri in self._items:
                raise PolicyError("duplicate_uri")
            self._items[uri] = OverflowItem(uri, payload, principal, now + ttl_ms)
            self._size += len(payload)
            return uri

    async def read(self, uri: ResourceUri, *, principal: str) -> tuple[bytes, int]:
        async with self._lock:
            now = self._clock()
            self._expire(now)
            item = self._items.get(uri)
            if item is None or item.principal != principal:
                raise PolicyError("not_found")
            return item.payload, item.expires_at_ms - now


@dataclass(frozen=True, slots=True)
class OverflowMiddleware:
    store: OverflowStore
    threshold_bytes: int
    ttl_ms: int = 60_000

    def __post_init__(self) -> None:
        if self.threshold_bytes < 0 or self.ttl_ms <= 0:
            raise ValueError("Invalid overflow policy")
        CachePolicy(ttl_ms=self.ttl_ms)

    async def apply(self, ctx: RequestContext, result: JsonObject) -> JsonObject:
        # Never rewrite intermediate MRTR/task/draft results.
        if result.get("resultType") != "complete":
            return result
        payload = compact_json(result)
        if len(payload) <= self.threshold_bytes:
            return result
        uri = await self.store.put(payload, principal=ctx.principal, ttl_ms=self.ttl_ms)
        reduced = tool_result(
            [
                {
                    "type": "resource_link",
                    "name": "Full result",
                    "uri": uri,
                    "mimeType": "application/json",
                    "size": len(payload),
                }
            ],
            structured_content={"overflow": True, "sizeBytes": len(payload)},
        )
        if "isError" in result:
            reduced["isError"] = result["isError"]
        return reduced

    async def read(self, ctx: RequestContext, uri: ResourceUri) -> JsonObject:
        payload, remaining = await self.store.read(uri, principal=ctx.principal)
        if remaining <= 0:
            raise PolicyError("not_found")
        content = ResourceContent(
            uri=uri, mime_type="application/json", text=payload.decode("utf-8")
        )
        return CachePolicy(ttl_ms=remaining, cache_scope="private").result(contents=[wire(content)])
