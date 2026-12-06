"""Deterministic tool listings and stateless extension negotiation."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass

from blitz_mcp.protocol import (
    DRAFT_ONLY_EXTENSIONS,
    VERSION,
    CachePolicy,
    JsonObject,
    PolicyError,
    Tool,
    application_validator,
    canonical_bytes,
    extension_settings,
    object_value,
    wire,
)


@dataclass(frozen=True, slots=True)
class ToolCatalog:
    tools: tuple[Tool, ...]
    schema_bytes: int


def order_tools(tools: Sequence[Tool], schema_budget_bytes: int) -> ToolCatalog:
    """Sort by name and enforce the shared canonical application-schema budget."""
    sorted_tools = tuple(sorted(tools, key=lambda tool: tool.name))
    if len({tool.name for tool in sorted_tools}) != len(sorted_tools):
        raise PolicyError("duplicate_name")
    size = 0
    for tool in sorted_tools:
        for schema in (tool.input_schema, tool.output_schema):
            if schema is not None:
                application_validator(schema)
                try:
                    size += len(canonical_bytes(schema))
                except ValueError as exc:
                    raise PolicyError("invalid_schema") from exc
    if size > schema_budget_bytes:
        raise PolicyError("schema_budget")
    return ToolCatalog(sorted_tools, size)


def check_discover(
    result: JsonObject,
    offered: Mapping[str, JsonObject],
    *,
    allowed_extensions: frozenset[str] = frozenset(),
) -> frozenset[str]:
    """Require the exact modern version; negotiate only advertised extensions."""
    if result.get("resultType") != "complete" or result.get("supportedVersions") != [VERSION]:
        raise PolicyError("unsupported_protocol")
    CachePolicy.model_validate(
        {"ttlMs": result.get("ttlMs"), "cacheScope": result.get("cacheScope")}
    )
    capabilities = object_value(result.get("capabilities"))
    extensions = extension_settings(capabilities)
    if (extensions.keys() & DRAFT_ONLY_EXTENSIONS) - allowed_extensions:
        raise PolicyError("unsupported_extension")
    if any(not isinstance(value, dict) for value in extensions.values()):
        raise PolicyError("invalid_capabilities")
    return frozenset(offered.keys() & extensions.keys())


def tools_projection(tools: Sequence[JsonObject], schema_budget_bytes: int) -> JsonObject:
    """Validate wire Tool values, retaining the ordered, exact wire objects."""
    try:
        parsed = [Tool.model_validate(tool) for tool in tools]
    except ValueError as exc:
        raise PolicyError("invalid_schema") from exc
    catalog = order_tools(parsed, schema_budget_bytes)
    return object_value(
        {
            "ok": True,
            "tools": [wire(tool) for tool in catalog.tools],
            "schemaBytes": catalog.schema_bytes,
        }
    )
