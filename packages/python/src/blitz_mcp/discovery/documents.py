"""Server Cards, AI Catalogs and MCP Registry server.json documents."""

from __future__ import annotations

from typing import Annotated, Literal, Self
from urllib.parse import urlsplit

from pydantic import Field, StringConstraints, field_validator, model_validator
from starlette.requests import Request
from starlette.responses import JSONResponse
from starlette.routing import Route

from blitz_mcp.protocol import (
    VERSION,
    JsonObject,
    NonEmpty,
    OpenModel,
    ResourceUri,
    wire,
)

CARD_SCHEMA = "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json"
REGISTRY_SCHEMA = "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"
CATALOG_TYPE = "application/mcp-server-card+json"
RegistryName = Annotated[
    str,
    StringConstraints(
        pattern=r"^[A-Za-z0-9.-]+/[A-Za-z0-9._-]+$",
        max_length=200,
    ),
]


def https_url(value: str) -> str:
    parts = urlsplit(ResourceUri(value))
    if parts.scheme != "https" or not parts.hostname or parts.username or parts.password:
        raise ValueError("Expected absolute HTTPS URL without user information")
    return value


class Repository(OpenModel):
    url: str
    source: str | None = None

    _https = field_validator("url")(https_url)


class RegistryRemote(OpenModel):
    type: Literal["streamable-http"] = "streamable-http"
    url: str

    _https = field_validator("url")(https_url)


class Remote(RegistryRemote):
    supported_protocol_versions: list[Literal["2026-07-28"]] | None = None
    extensions_info: dict[str, JsonObject] | None = None

    @model_validator(mode="after")
    def _versions(self) -> Self:
        if self.supported_protocol_versions is not None and self.supported_protocol_versions != [
            VERSION
        ]:
            raise ValueError("Expected exactly the stable protocol version")
        return self


class ServerCard(OpenModel):
    schema_uri: Literal[
        "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json"
    ] = Field(default=CARD_SCHEMA, alias="$schema")
    name: RegistryName
    version: NonEmpty
    description: NonEmpty
    remotes: list[Remote] = Field(min_length=1)
    title: str | None = None
    website_url: str | None = None
    repository: Repository | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @model_validator(mode="after")
    def _no_catalog(self) -> Self:
        if any(key in (self.__pydantic_extra__ or {}) for key in ("tools", "resources", "prompts")):
            raise ValueError("A Server Card must not embed MCP catalog listings")
        if self.website_url is not None:
            https_url(self.website_url)
        return self


class AiCatalogEntry(OpenModel):
    identifier: NonEmpty
    type: Literal["application/mcp-server-card+json"] = CATALOG_TYPE
    url: str | None = None
    data: ServerCard | None = None

    @model_validator(mode="after")
    def _one_representation(self) -> Self:
        ResourceUri(self.identifier)
        if (self.url is None) == (self.data is None):
            raise ValueError("Provide a Server Card URL or inline data, not both")
        if self.url is not None:
            https_url(self.url)
        return self


class AiCatalog(OpenModel):
    spec_version: Literal["1.0"] = "1.0"
    entries: list[AiCatalogEntry] = Field(min_length=1)

    @model_validator(mode="after")
    def _unique(self) -> Self:
        if len({entry.identifier for entry in self.entries}) != len(self.entries):
            raise ValueError("Duplicate catalog identifier")
        return self


class RegistryPackage(OpenModel):
    registry_type: Literal["npm", "pypi", "crates", "oci", "mcpb", "nuget"]
    identifier: NonEmpty
    version: NonEmpty
    transport: JsonObject

    @model_validator(mode="after")
    def _transport(self) -> Self:
        if self.transport.get("type") not in ("stdio", "streamable-http"):
            raise ValueError("Unsupported package transport")
        return self


class RegistryServer(OpenModel):
    schema_uri: Literal[
        "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"
    ] = Field(default=REGISTRY_SCHEMA, alias="$schema")
    name: RegistryName
    description: Annotated[str, StringConstraints(min_length=1, max_length=100)]
    version: NonEmpty
    remotes: list[RegistryRemote] | None = Field(default=None, min_length=1)
    packages: list[RegistryPackage] | None = Field(default=None, min_length=1)
    repository: Repository | None = None
    website_url: str | None = None

    @model_validator(mode="after")
    def _distribution(self) -> Self:
        if not self.remotes and not self.packages:
            raise ValueError("Registry manifest requires remotes or packages")
        if self.website_url is not None:
            https_url(self.website_url)
        return self


def discovery_routes(
    mcp_path: str,
    card: ServerCard,
    catalog: AiCatalog,
) -> list[Route]:
    """Mount the SEP-2127 documents beside an SDK Streamable HTTP endpoint."""
    if not mcp_path.startswith("/") or "?" in mcp_path or "#" in mcp_path:
        raise ValueError("MCP path must be an absolute HTTP path")
    card_doc = wire(card)
    catalog_doc = wire(catalog)

    async def server_card(_request: Request) -> JSONResponse:
        return JSONResponse(card_doc, media_type=CATALOG_TYPE)

    async def ai_catalog(_request: Request) -> JSONResponse:
        return JSONResponse(catalog_doc)

    return [
        Route(mcp_path.rstrip("/") + "/server-card", server_card, methods=["GET"]),
        Route("/.well-known/ai-catalog.json", ai_catalog, methods=["GET"]),
    ]
