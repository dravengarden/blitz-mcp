"""Local JSON Schema checking for application schemas; no remote retrieval."""

from __future__ import annotations

from collections.abc import Iterator
from typing import Protocol, cast
from urllib.parse import unquote

from jsonschema import Draft202012Validator, FormatChecker
from jsonschema.exceptions import SchemaError
from referencing import Registry

from .json import JsonObject, JsonValue
from .types import PolicyError


def walk(value: JsonValue) -> Iterator[JsonValue]:
    yield value
    if isinstance(value, dict):
        for child in value.values():
            yield from walk(child)
    elif isinstance(value, list):
        for child in value:
            yield from walk(child)


def pointer(value: JsonValue, path: str) -> JsonValue:
    if path == "":
        return value
    if not path.startswith("/"):
        raise ValueError("Invalid JSON Pointer")
    for part in path[1:].split("/"):
        token = part.replace("~1", "/").replace("~0", "~")
        if isinstance(value, dict):
            value = value[token]
        elif isinstance(value, list) and token.isdecimal():
            value = value[int(token)]
        else:
            raise ValueError("Invalid JSON Pointer")
    return value


class ApplicationValidator(Protocol):
    """The typed portion of jsonschema's validator used by runtime code."""

    def is_valid(self, instance: object, /) -> bool: ...


def application_validator(schema: JsonObject) -> ApplicationValidator:
    """Validate the schema itself and forbid network references."""
    try:
        Draft202012Validator.check_schema(schema)
        for node in walk(schema):
            if not isinstance(node, dict):
                continue
            # Limit references to this application schema, including in nested schemas.
            for key in ("$ref", "$dynamicRef"):
                if key in node:
                    ref = node[key]
                    if not isinstance(ref, str) or not ref.startswith("#/"):
                        raise ValueError("Nonlocal schema reference")
                    target = pointer(schema, unquote(ref[1:]))
                    if not isinstance(target, dict | bool):
                        raise ValueError("Reference is not a schema")
    except (SchemaError, ValueError, KeyError, IndexError, RecursionError) as exc:
        raise PolicyError("invalid_schema") from exc
    return cast(
        "ApplicationValidator",
        Draft202012Validator(schema, registry=Registry(), format_checker=FormatChecker()),
    )
