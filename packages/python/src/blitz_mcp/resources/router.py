"""Bounded static and RFC 6570 resource routing on the official SDK's UriTemplate."""

from __future__ import annotations

import base64
import binascii
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Self
from urllib.parse import unquote, urlsplit

from mcp import UriTemplate
from pydantic import Field, model_validator

from blitz_mcp.protocol import (
    CachePolicy,
    JsonObject,
    NonEmpty,
    OpenModel,
    PolicyError,
    RequestContext,
    ResourceUri,
    safe_relative,
    wire,
)

DEFAULT_MAX_BYTES = 16 << 20


def content_bytes(contents: JsonObject, *, max_bytes: int | None = None) -> bytes:
    """Decode exactly one of text/blob; check the budget on raw bytes."""
    try:
        if "text" in contents and "blob" not in contents and isinstance(contents["text"], str):
            raw = contents["text"].encode("utf-8")
        elif "blob" in contents and "text" not in contents and isinstance(contents["blob"], str):
            blob = contents["blob"]
            if max_bytes is not None and len(blob) > ((max_bytes + 2) // 3) * 4:
                raise PolicyError("size_limit")
            raw = base64.b64decode(blob, validate=True)
        else:
            raise PolicyError("invalid_contents")
    except (UnicodeError, binascii.Error) as exc:
        raise PolicyError("invalid_contents") from exc
    if max_bytes is not None and len(raw) > max_bytes:
        raise PolicyError("size_limit")
    return raw


def guard_path(root: str, uri: str) -> None:
    """Require the same scheme/authority and a strict decoded child of the root."""
    base, target = urlsplit(ResourceUri(root)), urlsplit(ResourceUri(uri))
    if (base.scheme, base.netloc) != (target.scheme, target.netloc):
        raise PolicyError("scheme_or_authority")
    try:
        prefix = unquote(base.path, errors="strict").rstrip("/") + "/"
        decoded = unquote(target.path, errors="strict")
        root_path = prefix.strip("/")
        if (
            (root_path and not safe_relative(root_path))
            or base.query
            or base.fragment
            or target.fragment
            or not decoded.startswith(prefix)
            or not safe_relative(decoded[len(prefix) :])
        ):
            raise PolicyError("outside_root")
    except UnicodeError as exc:
        raise PolicyError("outside_root") from exc


def guard_resource(root: str, uri: str, contents: JsonObject, max_bytes: int) -> bytes:
    guard_path(root, uri)
    return content_bytes(contents, max_bytes=max_bytes)


class ResourceContent(OpenModel):
    uri: ResourceUri
    mime_type: str | None = None
    text: str | None = None
    blob: str | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @model_validator(mode="after")
    def _one_representation(self) -> Self:
        if (self.text is None) == (self.blob is None):
            raise ValueError("Exactly one resource representation is required")
        return self

    def raw(self, max_bytes: int = DEFAULT_MAX_BYTES) -> bytes:
        return content_bytes(wire(self), max_bytes=max_bytes)

    @classmethod
    def from_bytes(
        cls,
        uri: ResourceUri,
        raw: bytes,
        mime_type: str | None = None,
        *,
        meta: JsonObject | None = None,
    ) -> ResourceContent:
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            return cls(
                uri=uri, blob=base64.b64encode(raw).decode("ascii"), mime_type=mime_type, meta=meta
            )
        return cls(uri=uri, text=text, mime_type=mime_type, meta=meta)


class ResourceDescriptor(OpenModel):
    uri: ResourceUri
    name: NonEmpty
    mime_type: str | None = None
    description: str | None = None
    size: int | None = Field(default=None, ge=0)
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class TemplateDescriptor(OpenModel):
    uri_template: NonEmpty
    name: NonEmpty
    mime_type: str | None = None
    description: str | None = None


type TemplateVariables = Mapping[str, str | list[str]]
type TemplateHandler = Callable[
    [RequestContext, ResourceUri, TemplateVariables], Awaitable[ResourceContent]
]


@dataclass(frozen=True, slots=True)
class _Static:
    descriptor: ResourceDescriptor
    content: ResourceContent
    policy: CachePolicy
    principals: frozenset[str] | None


@dataclass(frozen=True, slots=True)
class _Template:
    descriptor: TemplateDescriptor
    template: UriTemplate
    handler: TemplateHandler
    root: ResourceUri
    policy: CachePolicy
    principals: frozenset[str] | None


@dataclass(frozen=True, slots=True)
class ResolvedResource:
    route: str
    content: ResourceContent
    policy: CachePolicy

    def result(self) -> JsonObject:
        return self.policy.result(contents=[wire(self.content)])


def _visible(principal: str, allowed: frozenset[str] | None) -> bool:
    return allowed is None or principal in allowed


@dataclass(slots=True)
class ResourceRouter:
    """Independent resource registry. Static entries take precedence over templates.

    Matching uses the SDK's bounded inverse RFC 6570 matcher. Ambiguous matches
    are rejected instead of depending on registration order. Handlers receive
    decoded variables only after the concrete URI passes its root guard.
    """

    max_bytes: int = DEFAULT_MAX_BYTES
    list_policy: CachePolicy = field(default_factory=CachePolicy)
    _static: dict[ResourceUri, _Static] = field(default_factory=dict, init=False)
    _templates: dict[str, _Template] = field(default_factory=dict, init=False)

    def __post_init__(self) -> None:
        if self.max_bytes <= 0:
            raise ValueError("Resource budget must be positive")

    def add_static(
        self,
        content: ResourceContent,
        *,
        name: str | None = None,
        policy: CachePolicy | None = None,
        principals: frozenset[str] | None = None,
    ) -> ResourceDescriptor:
        if content.uri in self._static:
            raise PolicyError("duplicate_uri")
        raw = content.raw(self.max_bytes)
        descriptor = ResourceDescriptor(
            uri=content.uri,
            name=name or str(content.uri),
            mime_type=content.mime_type,
            size=len(raw),
            meta=content.meta,
        )
        hint = policy or CachePolicy()
        self._static[content.uri] = _Static(
            descriptor.model_copy(deep=True),
            content.model_copy(deep=True),
            hint.private() if principals is not None else hint,
            principals,
        )
        return descriptor

    def add_template(
        self,
        descriptor: TemplateDescriptor,
        handler: TemplateHandler,
        *,
        root: ResourceUri,
        policy: CachePolicy | None = None,
        principals: frozenset[str] | None = None,
    ) -> None:
        if descriptor.uri_template in self._templates:
            raise PolicyError("duplicate_uri")
        template = UriTemplate.parse(descriptor.uri_template)
        hint = policy or CachePolicy()
        self._templates[descriptor.uri_template] = _Template(
            descriptor.model_copy(deep=True),
            template,
            handler,
            root,
            hint.private() if principals is not None else hint,
            principals,
        )

    def list_resources(self, principal: str) -> JsonObject:
        restricted = any(entry.principals is not None for entry in self._static.values())
        policy = self.list_policy.private() if restricted else self.list_policy
        return policy.result(
            resources=[
                wire(entry.descriptor)
                for _, entry in sorted(self._static.items())
                if _visible(principal, entry.principals)
            ]
        )

    def list_templates(self, principal: str) -> JsonObject:
        restricted = any(entry.principals is not None for entry in self._templates.values())
        policy = self.list_policy.private() if restricted else self.list_policy
        return policy.result(
            resourceTemplates=[
                wire(entry.descriptor)
                for _, entry in sorted(self._templates.items())
                if _visible(principal, entry.principals)
            ]
        )

    def _matches(
        self, principal: str, uri: ResourceUri
    ) -> Sequence[tuple[_Template, TemplateVariables]]:
        matches: list[tuple[_Template, TemplateVariables]] = []
        for entry in self._templates.values():
            if not _visible(principal, entry.principals):
                continue
            variables = entry.template.match(uri)
            if variables is not None:
                guard_path(entry.root, uri)
                matches.append((entry, variables))
        if len(matches) > 1:
            raise PolicyError("ambiguous_uri")
        return matches

    def can_read(self, principal: str, uri: ResourceUri) -> bool:
        if (entry := self._static.get(uri)) is not None:
            return _visible(principal, entry.principals)
        try:
            return bool(self._matches(principal, uri))
        except PolicyError:
            return False

    async def resolve(self, ctx: RequestContext, uri: ResourceUri) -> ResolvedResource:
        if (entry := self._static.get(uri)) is not None:
            if not _visible(ctx.principal, entry.principals):
                raise PolicyError("not_found")
            return ResolvedResource("static", entry.content.model_copy(deep=True), entry.policy)
        matches = self._matches(ctx.principal, uri)
        if not matches:
            raise PolicyError("not_found")
        template, variables = matches[0]
        contents = await template.handler(ctx, uri, variables)
        if contents.uri != uri:
            raise PolicyError("uri_mismatch")
        contents.raw(self.max_bytes)
        return ResolvedResource("template", contents, template.policy)
