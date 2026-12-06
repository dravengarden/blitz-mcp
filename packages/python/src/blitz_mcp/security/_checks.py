"""Shared, side-effect-free value checks for the security module."""

from __future__ import annotations

import re
from typing import cast
from urllib.parse import urlsplit

from jsonschema import FormatChecker

_FORMATS = FormatChecker()
_HTTPS = re.compile(r"https://[^\s]+")


def is_uri(value: object) -> bool:
    """An RFC 3986 URI (the JSON Schema ``uri`` format), without retrieval."""
    return isinstance(value, str) and _FORMATS.conforms(value, "uri")


def is_https_uri(value: object, *, fragment: bool = True) -> bool:
    """An absolute ``https://`` URI with a host and no whitespace."""
    if not isinstance(value, str) or _HTTPS.fullmatch(value) is None or not is_uri(value):
        return False
    try:
        parts = urlsplit(value)
    except ValueError:
        return False
    if not parts.hostname:
        return False
    return fragment or ("#" not in value)


def is_header_safe(value: str) -> bool:
    """Printable ASCII without quote or backslash, safe in a quoted header parameter."""
    return all(0x20 <= ord(char) <= 0x7E and char not in '"\\' for char in value)


def is_nonempty_string(value: object) -> bool:
    return isinstance(value, str) and value != ""


def unique_strings(value: object) -> list[str] | None:
    """Return the list when it is an array of unique strings, else ``None``."""
    if not isinstance(value, list):
        return None
    items: list[str] = []
    for item in cast("list[object]", value):
        if not isinstance(item, str):
            return None
        items.append(item)
    return items if len(set(items)) == len(items) else None


def pointer_token(value: str) -> str:
    """Escape one JSON Pointer reference token."""
    return value.replace("~", "~0").replace("/", "~1")
