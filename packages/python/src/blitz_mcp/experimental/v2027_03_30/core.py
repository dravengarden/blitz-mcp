"""Opt-in draft-03 CIMD and restored per-input metadata shapes.

This is a draft policy projection. Actual transports use the released SDK's
2026-07-28 carrier; these helpers do not claim a finalized future wire version.
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass
from typing import Literal, Self
from urllib.parse import unquote, urlsplit

from pydantic import ConfigDict, Field, field_validator, model_validator

from blitz_mcp.discovery import https_url
from blitz_mcp.mrtr import ElicitResult as StableElicitResult
from blitz_mcp.mrtr import FormParams, UrlParams
from blitz_mcp.protocol import (
    INT53,
    NAMESPACE,
    VERSION,
    JsonObject,
    NonEmpty,
    OpenModel,
    PolicyError,
    ResourceUri,
    StrictModel,
)

VERSION_PREVIEW = "2027-03-30"
FILES = NAMESPACE + "files"
INTERCEPTORS = NAMESPACE + "interceptors"
EVENTS = NAMESPACE + "events"
VARIANTS = NAMESPACE + "variants"
FILESYSTEMS = NAMESPACE + "filesystems"
EXTENSIONS = frozenset({FILES, INTERCEPTORS, EVENTS, VARIANTS, FILESYSTEMS})


@dataclass(frozen=True, slots=True)
class PreviewNegotiation:
    protocol_version: str
    extensions: tuple[str, ...]


def negotiate(
    enabled: bool,
    requested: Iterable[str],
    peer_extensions: Iterable[str],
) -> PreviewNegotiation:
    """The draft policy gate, independent of the transport's released carrier."""
    if not enabled:
        return PreviewNegotiation(VERSION, ())
    return PreviewNegotiation(
        VERSION_PREVIEW,
        tuple(sorted(EXTENSIONS & set(requested) & set(peer_extensions))),
    )


class CimdDocument(OpenModel):
    """CIMD draft-03 decoded document. Fetching/authentication stays with the caller."""

    model_config = ConfigDict(alias_generator=None)
    client_id: str
    client_name: NonEmpty
    redirect_uris: list[ResourceUri] = Field(min_length=1)
    token_endpoint_auth_method: Literal["none", "private_key_jwt"] | None = None
    client_uri: str | None = None
    logo_uri: str | None = None
    jwks_uri: str | None = None
    token_endpoint_auth_methods_supported: list[Literal["none", "private_key_jwt"]] | None = None

    @model_validator(mode="after")
    def _document(self) -> Self:
        https_url(self.client_id)
        url = urlsplit(self.client_id)
        if (
            not url.path.startswith("/")
            or url.path == "/"
            or url.fragment
            or any(part in (".", "..") for part in unquote(url.path).split("/"))
            or any(
                key in (self.__pydantic_extra__ or {})
                for key in ("client_secret", "client_secret_expires_at")
            )
            or len(set(self.redirect_uris)) != len(self.redirect_uris)
        ):
            raise ValueError("Invalid draft-03 client document")
        for value in (self.client_uri, self.logo_uri, self.jwks_uri):
            if value is not None:
                https_url(value)
        return self


def validate_cimd_fetch(
    *,
    draft: str,
    document: JsonObject,
    requested_id: str,
    fetched_id: str,
    status: int,
    redirected: bool,
) -> CimdDocument:
    if draft != "03":
        raise PolicyError("unsupported_draft")
    try:
        parsed = CimdDocument.model_validate(document)
    except ValueError as exc:
        raise PolicyError("invalid_document") from exc
    if parsed.client_id != requested_id or parsed.client_id != fetched_id:
        raise PolicyError("identifier_mismatch")
    if status != 200 or redirected:
        raise PolicyError("invalid_fetch")
    return parsed


class CreateMessage(StrictModel):
    role: Literal["user", "assistant"]
    content: JsonObject


class CreateMessageRequestParams(OpenModel):
    messages: list[CreateMessage]
    max_tokens: int = Field(ge=1, le=INT53)
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class ElicitRequestFormParams(FormParams):
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class ElicitRequestURLParams(UrlParams):
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class ElicitResult(StableElicitResult):
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


class Root(OpenModel):
    uri: ResourceUri
    name: str | None = None

    @field_validator("uri")
    @classmethod
    def _file_uri(cls, uri: ResourceUri) -> ResourceUri:
        if not uri.startswith("file:"):
            raise ValueError("Expected a file URI")
        return uri


class ListRootsResult(OpenModel):
    roots: list[Root]
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )
