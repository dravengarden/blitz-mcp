"""Draft revision-conditional resource operations on a bounded virtual filesystem."""

from __future__ import annotations

import uuid
from dataclasses import dataclass

import anyio

from blitz_mcp.protocol import (
    CachePolicy,
    JsonObject,
    PolicyError,
    Registrar,
    RequestContext,
    ResourceUri,
    complete,
    object_value,
    string,
    wire,
)
from blitz_mcp.resources import (
    ResourceContent,
    ResourceDescriptor,
    content_bytes,
    guard_path,
)

from .core import FILESYSTEMS


def check_precondition(
    method: str,
    current_revision: str | None,
    *,
    if_match: str | None = None,
    if_none_match: str | None = None,
) -> None:
    if method not in ("resources/write", "resources/delete"):
        raise PolicyError("unsupported")
    if (
        (if_match is None) == (if_none_match is None)
        or if_match == ""
        or (if_none_match is not None and (if_none_match != "*" or method == "resources/delete"))
    ):
        raise PolicyError("invalid_precondition")
    if if_none_match is not None:
        if current_revision is not None:
            raise PolicyError("already_exists")
    elif current_revision is None:
        raise PolicyError("not_found")
    elif current_revision != if_match:
        raise PolicyError("revision_mismatch")


@dataclass(frozen=True, slots=True)
class FileRecord:
    content: ResourceContent
    revision: str
    size: int

    def descriptor(self) -> ResourceDescriptor:
        return ResourceDescriptor(
            uri=self.content.uri,
            name=self.content.uri.rsplit("/", 1)[-1],
            mime_type=self.content.mime_type,
            size=self.size,
        )


class RevisionedFilesystem:
    """Virtual resources, never arbitrary OS paths. Each authorization scope is isolated."""

    def __init__(
        self,
        root: ResourceUri,
        *,
        max_file_bytes: int = 1 << 20,
        max_total_bytes: int = 16 << 20,
        max_entries: int = 4096,
    ) -> None:
        if min(max_file_bytes, max_total_bytes, max_entries) <= 0:
            raise ValueError("Invalid filesystem bounds")
        self.root = root
        self._max_file = max_file_bytes
        self._max_total = max_total_bytes
        self._max_entries = max_entries
        self._records: dict[tuple[str, ResourceUri], FileRecord] = {}
        self._size = 0
        self._lock = anyio.Lock()

    async def stat(self, principal: str, uri: ResourceUri) -> FileRecord:
        guard_path(self.root, uri)
        async with self._lock:
            record = self._records.get((principal, uri))
            if record is None:
                raise PolicyError("not_found")
            return FileRecord(record.content.model_copy(deep=True), record.revision, record.size)

    async def write(
        self,
        principal: str,
        uri: ResourceUri,
        contents: JsonObject,
        *,
        if_match: str | None = None,
        if_none_match: str | None = None,
    ) -> JsonObject:
        guard_path(self.root, uri)
        raw = content_bytes(contents, max_bytes=self._max_file)
        payload = ResourceContent.model_validate({**contents, "uri": uri})
        async with self._lock:
            key = (principal, uri)
            previous = self._records.get(key)
            revision = previous.revision if previous else None
            check_precondition(
                "resources/write", revision, if_match=if_match, if_none_match=if_none_match
            )
            new_size = self._size + len(raw) - (previous.size if previous else 0)
            if new_size > self._max_total or (
                previous is None and len(self._records) >= self._max_entries
            ):
                raise PolicyError("size_limit")
            record = FileRecord(payload, uuid.uuid4().hex, len(raw))
            self._records[key] = record
            self._size = new_size
            change: JsonObject = {
                "effect": "updated" if previous else "created",
                "uri": uri,
                "revision": record.revision,
            }
            if revision is not None:
                change["previousRevision"] = revision
            return complete(
                resource=wire(record.descriptor()), revision=record.revision, changes=[change]
            )

    async def delete(self, principal: str, uri: ResourceUri, *, if_match: str) -> JsonObject:
        guard_path(self.root, uri)
        async with self._lock:
            key = (principal, uri)
            previous = self._records.get(key)
            check_precondition(
                "resources/delete", previous.revision if previous else None, if_match=if_match
            )
            assert previous is not None
            del self._records[key]
            self._size -= previous.size
            return complete(
                changes=[
                    {
                        "effect": "deleted",
                        "uri": uri,
                        "previousRevision": previous.revision,
                    }
                ]
            )

    async def read(self, principal: str, uri: ResourceUri) -> JsonObject:
        record = await self.stat(principal, uri)
        return CachePolicy().result(contents=[wire(record.content)])

    def register(self, server: Registrar) -> None:
        server.advertise(FILESYSTEMS)

        async def stat(ctx: RequestContext, params: JsonObject) -> JsonObject:
            record = await self.stat(ctx.principal, ResourceUri(string(params.get("uri"))))
            return CachePolicy().result(
                resource=wire(record.descriptor()), revision=record.revision
            )

        async def write_resource(ctx: RequestContext, params: JsonObject) -> JsonObject:
            return await self.write(
                ctx.principal,
                ResourceUri(string(params.get("uri"))),
                object_value(params.get("contents")),
                if_match=string(params["ifMatch"]) if "ifMatch" in params else None,
                if_none_match=string(params["ifNoneMatch"]) if "ifNoneMatch" in params else None,
            )

        async def delete_resource(ctx: RequestContext, params: JsonObject) -> JsonObject:
            if "ifNoneMatch" in params:
                raise PolicyError("invalid_precondition")
            return await self.delete(
                ctx.principal,
                ResourceUri(string(params.get("uri"))),
                if_match=string(params.get("ifMatch")),
            )

        server.add_method("resources/stat", stat, extension=FILESYSTEMS)
        server.add_method("resources/write", write_resource, extension=FILESYSTEMS)
        server.add_method("resources/delete", delete_resource, extension=FILESYSTEMS)
