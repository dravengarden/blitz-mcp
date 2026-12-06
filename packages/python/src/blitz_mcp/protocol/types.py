"""Strict wire models and validated nominal identifiers for MCP 2026-07-28."""

from __future__ import annotations

import re
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from typing import Annotated, ClassVar, Literal, Protocol, Self
from urllib.parse import unquote, urlsplit

from jsonschema import FormatChecker
from pydantic import BaseModel, ConfigDict, Field, GetCoreSchemaHandler, StringConstraints
from pydantic.alias_generators import to_camel
from pydantic_core import core_schema

from .json import INT53, JsonObject, JsonValue, object_value

VERSION = "2026-07-28"
NAMESPACE = "io.modelcontextprotocol/"
VERSION_META = NAMESPACE + "protocolVersion"
CLIENT_CAPABILITIES_META = NAMESPACE + "clientCapabilities"
SERVER_INFO_META = NAMESPACE + "serverInfo"
SUBSCRIPTION_ID_META = NAMESPACE + "subscriptionId"
SKILLS = NAMESPACE + "skills"
TASKS = NAMESPACE + "tasks"
UI = NAMESPACE + "ui"

# Deny draft identifiers without importing any preview implementation.
DRAFT_ONLY_EXTENSIONS = frozenset(
    NAMESPACE + name
    for name in (
        "files",
        "interceptors",
        "events",
        "variants",
        "filesystems",
        "server-variants",
        "resource-operations",
    )
)
VARIANT_META = NAMESPACE + "server-variant"

type RequestId = str | int
type CacheScope = Literal["public", "private"]
NonEmpty = Annotated[str, StringConstraints(min_length=1)]
Milliseconds = Annotated[int, Field(ge=0, le=INT53)]


class PolicyError(ValueError):
    """A bounded refusal reason, safe to use as an error category."""

    def __init__(self, reason: str) -> None:
        self.reason = reason
        super().__init__(reason)


class StrictModel(BaseModel):
    model_config = ConfigDict(
        strict=True,
        frozen=True,
        extra="forbid",
        populate_by_name=True,
        alias_generator=to_camel,
        hide_input_in_errors=True,
    )


class OpenModel(StrictModel):
    """An extensible MCP object whose unknown fields must still be JSON."""

    model_config = ConfigDict(extra="allow")
    # Pydantic explicitly supports typing allowed extra fields on subclasses.
    __pydantic_extra__: dict[str, JsonValue] = Field(init=False)  # pyright: ignore[reportIncompatibleVariableOverride]


class _Identifier(str):
    _pattern: ClassVar[re.Pattern[str]] = re.compile(r"[\s\S]+")
    _max_bytes: ClassVar[int] = 65_536

    def __new__(cls, value: object) -> Self:
        if (
            not isinstance(value, str)
            or len(value.encode("utf-8")) > cls._max_bytes
            or cls._pattern.fullmatch(value) is None
        ):
            raise ValueError("Invalid identifier")
        return super().__new__(cls, value)

    @classmethod
    def __get_pydantic_core_schema__(
        cls,
        _source_type: object,
        _handler: GetCoreSchemaHandler,
    ) -> core_schema.CoreSchema:
        return core_schema.no_info_after_validator_function(
            cls, core_schema.str_schema(strict=True)
        )


_FORMATS = FormatChecker()


class ResourceUri(_Identifier):
    """An absolute URI. Routing additionally checks containment of decoded paths."""

    _pattern = re.compile(r"[A-Za-z][A-Za-z0-9+.-]*:[^\x00-\x20\x7f]+")
    _max_bytes = 8192

    def __new__(cls, value: object) -> Self:
        result = super().__new__(cls, value)
        if not _FORMATS.conforms(result, "uri") or re.search(r"%(?![0-9a-fA-F]{2})", result):
            raise ValueError("Invalid resource URI")
        urlsplit(result)  # Reject malformed authority, including invalid brackets.
        return result


def safe_relative(path: str) -> bool:
    """Accept only nonempty, unambiguous relative path segments."""
    return (
        all(part not in ("", ".", "..") for part in path.split("/"))
        and not any(ord(char) < 32 or char == "\\" or ord(char) == 127 for char in path)
        and re.search(r"%[0-9a-fA-F]{2}", path) is None
    )


class SkillUri(ResourceUri):
    """The URI of a skill entrypoint (not of an arbitrary bundled file)."""

    _pattern = re.compile(r"skill://[^/?#]+(?:/[^/?#]+)*/SKILL\.md")

    def __new__(cls, value: object) -> Self:
        result = super().__new__(cls, value)
        if not safe_relative(unquote(result.removeprefix("skill://"), errors="strict")):
            raise ValueError("Invalid skill path")
        return result


class Sha256Digest(_Identifier):
    _pattern = re.compile(r"sha256:[0-9a-f]{64}")
    _max_bytes = 71


class ContinuationToken(_Identifier):
    """Opaque, nonempty continuation state with a bounded wire size."""

    _pattern = re.compile(r"[^\x00-\x20\x7f]+")
    _max_bytes = 65_536


class TaskId(_Identifier):
    _pattern = re.compile(r"[^\x00-\x1f\x7f]+")
    _max_bytes = 1024


@dataclass(frozen=True, slots=True)
class SubscriptionId:
    """The originating JSON-RPC request id; preserve integer/string identity."""

    value: RequestId

    def __post_init__(self) -> None:
        if not (
            isinstance(self.value, str)
            or (type(self.value) is int and -INT53 <= self.value <= INT53)
        ):
            raise ValueError("Invalid subscription id")


class CachePolicy(StrictModel):
    ttl_ms: Milliseconds = 0
    cache_scope: CacheScope = "private"

    def result(self, **fields: object) -> JsonObject:
        return object_value(
            {
                **fields,
                "resultType": "complete",
                "ttlMs": self.ttl_ms,
                "cacheScope": self.cache_scope,
            }
        )

    def private(self) -> CachePolicy:
        return CachePolicy(ttl_ms=self.ttl_ms, cache_scope="private")


class Tool(OpenModel):
    name: NonEmpty
    input_schema: JsonObject
    output_schema: JsonObject | None = None
    description: str | None = None
    title: str | None = None
    annotations: JsonObject | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class ToolCall(OpenModel):
    name: NonEmpty
    arguments: JsonObject = Field(default_factory=dict)
    request_state: ContinuationToken | None = None
    input_responses: dict[str, JsonObject] | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class CompleteResult(OpenModel):
    result_type: Literal["complete"]
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


def complete(**fields: object) -> JsonObject:
    return object_value({**fields, "resultType": "complete"})


def tool_result(
    content: list[JsonObject] | None = None,
    *,
    structured_content: JsonValue = None,
    is_error: bool | None = None,
) -> JsonObject:
    result = complete(content=list(content or ()))
    if structured_content is not None:
        result["structuredContent"] = structured_content
    if is_error is not None:
        result["isError"] = is_error
    return result


@dataclass(frozen=True, slots=True)
class RequestContext:
    """A trusted, application-supplied authorization context, never a client claim."""

    principal: str
    method: str
    capabilities: JsonObject
    meta: JsonObject
    request_id: RequestId | None = None

    def supports(self, extension: str) -> bool:
        extensions = self.capabilities.get("extensions", {})
        return isinstance(extensions, dict) and isinstance(extensions.get(extension), dict)

    def require(self, extension: str) -> None:
        if not self.supports(extension):
            raise PolicyError("missing_client_capability")


type RpcHandler = Callable[[RequestContext, JsonObject], Awaitable[JsonObject]]
type ToolHandler = Callable[[RequestContext, ToolCall], Awaitable[JsonObject]]


class Registrar(Protocol):
    """Composition seam for extensions, without a dependency on the server facade."""

    def advertise(self, identifier: str, settings: JsonObject | None = None) -> None: ...

    def add_method(self, method: str, handler: RpcHandler, *, extension: str) -> None: ...


class Rpc(Protocol):
    """A typed asynchronous request surface for independently composed clients."""

    async def rpc(self, method: str, params: JsonObject | None = None, /) -> JsonObject: ...


def extension_settings(capabilities: Mapping[str, JsonValue]) -> JsonObject:
    return object_value(capabilities.get("extensions", {}))
