"""HTTP routing header mirrors, including SEP-2640 and SEP-2663 names."""

from __future__ import annotations

from collections.abc import Mapping

from mcp.shared.inbound import encode_header_value

from blitz_mcp.protocol import VERSION_META, JsonObject, PolicyError, object_value, string

NAME_FIELDS: Mapping[str, str] = {
    "tools/call": "name",
    "prompts/get": "name",
    "resources/read": "uri",
    "skills/get": "uri",
    "resources/directory/read": "uri",
    "tasks/get": "taskId",
    "tasks/update": "taskId",
    "tasks/cancel": "taskId",
}


def routing_headers(method: str, params: JsonObject) -> dict[str, str]:
    headers = {
        "Mcp-Method": method,
        "Mcp-Protocol-Version": string(object_value(params.get("_meta")).get(VERSION_META)),
    }
    field = NAME_FIELDS.get(method)
    if field is not None:
        headers["Mcp-Name"] = encode_header_value(string(params.get(field)))
    return headers


def check_headers(expected: Mapping[str, str], received: Mapping[str, str]) -> None:
    folded: dict[str, str] = {}
    for key, value in received.items():
        lower = key.lower()
        if lower in folded and lower in ("mcp-method", "mcp-protocol-version", "mcp-name"):
            raise PolicyError("header_mismatch")
        folded[lower] = value
    if any(folded.get(name.lower()) != value for name, value in expected.items()) or (
        "Mcp-Name" not in expected and "mcp-name" in folded
    ):
        raise PolicyError("header_mismatch")
