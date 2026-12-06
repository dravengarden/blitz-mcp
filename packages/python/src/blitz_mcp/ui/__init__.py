"""MCP Apps dual-track output: HTML in a resource, compact data for the model."""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Literal, Self

from pydantic import model_validator

from blitz_mcp.protocol import (
    UI,
    CachePolicy,
    JsonObject,
    PolicyError,
    Registrar,
    ResourceUri,
    StrictModel,
    Tool,
    compact_json,
    object_value,
    tool_result,
    wire,
)
from blitz_mcp.protocol.schema import walk
from blitz_mcp.resources import ResourceContent, ResourceRouter

MIME_TYPE = "text/html;profile=mcp-app"
type Visibility = Literal["model", "app"]
_ORIGIN = re.compile(r"https://[A-Za-z0-9.-]+(?::[0-9]+)?")


def _ui_uri(uri: ResourceUri) -> ResourceUri:
    if not uri.startswith("ui://") or "?" in uri or "#" in uri:
        raise ValueError("Expected a UI resource URI")
    return uri


class Csp(StrictModel):
    """Explicit HTTPS origins only. The host remains responsible for its sandbox."""

    connect_domains: list[str] | None = None
    resource_domains: list[str] | None = None
    frame_domains: list[str] | None = None
    base_uri_domains: list[str] | None = None

    @model_validator(mode="after")
    def _origins(self) -> Self:
        for origins in (
            self.connect_domains,
            self.resource_domains,
            self.frame_domains,
            self.base_uri_domains,
        ):
            if origins is None:
                continue
            if len(origins) != len(set(origins)) or any(
                _ORIGIN.fullmatch(origin) is None for origin in origins
            ):
                raise ValueError("CSP allows unique explicit HTTPS origins only")
        return self


def bind_tool(
    tool: Tool,
    uri: ResourceUri,
    *,
    visibility: tuple[Visibility, ...] = ("model", "app"),
) -> Tool:
    _ui_uri(uri)
    if len(visibility) != len(set(visibility)) or any(
        v not in ("model", "app") for v in visibility
    ):
        raise ValueError("Invalid app visibility")
    if tool.meta is not None and "ui" in tool.meta:
        raise ValueError("Tool already has UI metadata")
    meta = object_value(
        {**(tool.meta or {}), "ui": {"resourceUri": uri, "visibility": list(visibility)}}
    )
    return Tool.model_validate({**wire(tool), "_meta": meta})


def html_resource(uri: ResourceUri, html: str, *, csp: Csp | None = None) -> ResourceContent:
    policy = csp or Csp(
        connect_domains=[], resource_domains=[], frame_domains=[], base_uri_domains=[]
    )
    return ResourceContent(
        uri=_ui_uri(uri),
        text=html,
        mime_type=MIME_TYPE,
        meta={"ui": {"csp": wire(policy)}},
    )


def summary_result(
    summary: JsonObject, *, max_bytes: int = 512, text: str | None = None
) -> JsonObject:
    """Keep the structured model track independently bounded."""
    raw = compact_json(summary)
    if len(raw) > max_bytes:
        raise PolicyError("summary_budget")
    # Bound the text track as well; it must not be used to smuggle the HTML.
    message = text if text is not None else raw.decode("utf-8")
    if len(message.encode("utf-8")) > max_bytes:
        raise PolicyError("summary_budget")
    return tool_result([{"type": "text", "text": message}], structured_content=summary)


def validate_bundle(
    tool: Tool,
    resource: ResourceContent,
    result: JsonObject,
    max_summary_bytes: int,
) -> None:
    """Check the tool-to-resource linkage, CSP and non-inline HTML invariant."""
    try:
        tool_ui = object_value((tool.meta or {}).get("ui"))
        resource_ui = object_value((resource.meta or {}).get("ui"))
        _ui_uri(ResourceUri(str(tool_ui.get("resourceUri"))))
        _ui_uri(resource.uri)
        if (
            resource.mime_type != MIME_TYPE
            or resource.text is None
            or "csp" in tool_ui
            or "permissions" in tool_ui
            or result.get("resultType") != "complete"
            or not isinstance(result.get("content"), list)
            or "structuredContent" not in result
        ):
            raise ValueError("Invalid app bundle")
        Csp.model_validate(resource_ui.get("csp"))
        if "visibility" in tool_ui:
            visibility = tool_ui["visibility"]
            if (
                not isinstance(visibility, list)
                or any(item not in ("model", "app") for item in visibility)
                or len(visibility) != len({str(item) for item in visibility})
            ):
                raise ValueError("Invalid app visibility")
    except ValueError as exc:
        raise PolicyError("invalid_ui") from exc
    if tool_ui.get("resourceUri") != resource.uri:
        raise PolicyError("uri_mismatch")
    if len(compact_json(result["structuredContent"])) > max_summary_bytes:
        raise PolicyError("summary_budget")
    if resource.text and any(
        isinstance(item, str) and resource.text in item for item in walk(result)
    ):
        raise PolicyError("inline_html")


@dataclass(frozen=True, slots=True)
class App:
    tool: Tool
    resource: ResourceContent
    summary_budget: int = 512

    @classmethod
    def create(
        cls,
        tool: Tool,
        uri: ResourceUri,
        html: str,
        *,
        csp: Csp | None = None,
        summary_budget: int = 512,
    ) -> App:
        return cls(bind_tool(tool, uri), html_resource(uri, html, csp=csp), summary_budget)

    def register(self, server: Registrar, resources: ResourceRouter) -> None:
        server.advertise(UI, {"mimeTypes": [MIME_TYPE]})
        resources.add_static(self.resource, name=self.tool.name, policy=CachePolicy())

    def result(self, summary: JsonObject, *, text: str | None = None) -> JsonObject:
        result = summary_result(summary, max_bytes=self.summary_budget, text=text)
        validate_bundle(self.tool, self.resource, result, self.summary_budget)
        return result
