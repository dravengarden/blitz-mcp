"""Typed JSON boundary, and the restricted blitz-conformance-json-v1 encoding."""

from __future__ import annotations

import hashlib
import json
import math
from collections.abc import Mapping, Sequence
from typing import cast

from pydantic import BaseModel

type JsonValue = bool | int | float | str | list[JsonValue] | dict[str, JsonValue] | None
type JsonObject = dict[str, JsonValue]

INT53 = (1 << 53) - 1
CANONICALIZATION = "blitz-conformance-json-v1"


def json_value(value: object, *, depth: int = 0) -> JsonValue:
    """Validate/copy an untyped SDK or deserialization boundary into typed JSON."""
    if depth > 128:
        raise ValueError("JSON nesting limit exceeded")
    if value is None or isinstance(value, bool | int):
        return value
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError("Non-finite JSON number")
        return value
    if isinstance(value, str):
        value.encode("utf-8", errors="strict")
        return value
    if isinstance(value, Mapping):
        result: JsonObject = {}
        items = cast("Mapping[object, object]", value)
        for key, child in items.items():
            if not isinstance(key, str):
                raise ValueError("JSON keys must be strings")
            key.encode("utf-8", errors="strict")
            result[key] = json_value(child, depth=depth + 1)
        return result
    if isinstance(value, list):
        children = cast("Sequence[object]", value)
        return [json_value(child, depth=depth + 1) for child in children]
    raise ValueError("Expected a JSON value")


def object_value(value: object) -> JsonObject:
    """Validate a JSON object, without coercing scalars or non-string keys."""
    result = json_value(value)
    if not isinstance(result, dict):
        raise ValueError("Expected a JSON object")
    return result


def array(value: JsonValue) -> list[JsonValue]:
    if not isinstance(value, list):
        raise ValueError("Expected a JSON array")
    return value


def string(value: JsonValue) -> str:
    if not isinstance(value, str):
        raise ValueError("Expected a string")
    return value


def integer(value: JsonValue) -> int:
    if type(value) is not int:
        raise ValueError("Expected an integer")
    return value


def boolean(value: JsonValue) -> bool:
    if not isinstance(value, bool):
        raise ValueError("Expected a boolean")
    return value


def objects(value: JsonValue) -> list[JsonObject]:
    return [object_value(item) for item in array(value)]


def strings(value: JsonValue) -> list[str]:
    return [string(item) for item in array(value)]


def _unique_pairs(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("Duplicate JSON key")
        result[key] = value
    return result


def _reject_number(_token: str) -> float:
    raise ValueError("Number not admitted by canonical JSON")


def loads(data: str | bytes, *, canonical_subset: bool = False) -> JsonValue:
    """Decode unique-key JSON; canonical mode also rejects fractional/exponent tokens."""
    if isinstance(data, bytes):
        data = data.decode("utf-8")
    if canonical_subset:
        value: object = json.loads(
            data,
            object_pairs_hook=_unique_pairs,
            parse_float=_reject_number,
            parse_constant=_reject_number,
        )
    else:
        value = json.loads(data, object_pairs_hook=_unique_pairs, parse_constant=_reject_number)
    checked = json_value(value)
    if canonical_subset:
        _check_canonical(checked)
    return checked


def _check_canonical(value: JsonValue) -> None:
    if isinstance(value, float):
        raise ValueError("Canonical JSON admits only integers")
    if type(value) is int and not -INT53 <= value <= INT53:
        raise ValueError("Canonical JSON integer out of range")
    if isinstance(value, dict):
        for key, child in value.items():
            if not key.isascii():
                raise ValueError("Canonical JSON keys must be ASCII")
            _check_canonical(child)
    elif isinstance(value, list):
        for child in value:
            _check_canonical(child)


def compact_json(value: JsonValue) -> bytes:
    """Compact, sorted UTF-8 JSON for ordinary MCP values (including finite floats)."""
    return json.dumps(
        json_value(value),
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
        allow_nan=False,
    ).encode("utf-8")


def canonical_bytes(value: JsonValue) -> bytes:
    """Encode the deliberately restricted cross-language conformance subset."""
    checked = json_value(value)
    _check_canonical(checked)
    return compact_json(checked)


def sha256(raw: bytes) -> str:
    return "sha256:" + hashlib.sha256(raw).hexdigest()


def json_digest(value: JsonValue) -> str:
    return sha256(canonical_bytes(value))


def wire(model: BaseModel, *, exclude_none: bool = True) -> JsonObject:
    """Convert a Pydantic model to a fresh JSON object using MCP field aliases."""
    return object_value(model.model_dump(mode="json", by_alias=True, exclude_none=exclude_none))
