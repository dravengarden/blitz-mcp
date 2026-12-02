"""Strict raw-ingress JSON validator, RFC 8785 JCS serializer, and SHA-256 digests."""

from __future__ import annotations

import hashlib
import json
import re
from typing import Any

MAX_BYTES = 1 << 20
MAX_DEPTH = 64
INT53 = (1 << 53) - 1
_INT_RE = re.compile(r"-?(0|[1-9][0-9]*)")
_DEC_RE = re.compile(r"-?(0|[1-9][0-9]*)(\.[0-9]+)?")


class RejectError(Exception):
    """Raw input refused; ``code`` is the stable reason."""

    def __init__(self, code: str, path: str = "") -> None:
        super().__init__(f"{code} at {path or '/'}")
        self.code = code
        self.path = path


class _Num:
    __slots__ = ("token",)

    def __init__(self, token: str) -> None:
        self.token = token


def _pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    seen: set[str] = set()
    for key, _ in pairs:
        if key in seen:
            raise RejectError("duplicate_key")
        seen.add(key)
    return dict(pairs)


def _esc(segment: str) -> str:
    return segment.replace("~", "~0").replace("/", "~1")


def _unesc(segment: str) -> str:
    return segment.replace("~1", "/").replace("~0", "~")


def _render_path(segs: tuple[str | int, ...]) -> str:
    return "".join(f"/{s if isinstance(s, int) else _esc(s)}" for s in segs)


def _check_strings(value: Any, path: str, depth: int) -> None:
    if depth > MAX_DEPTH:
        raise RejectError("too_deep", path)
    if isinstance(value, str):
        if any(0xD800 <= ord(c) <= 0xDFFF for c in value):
            raise RejectError("lone_surrogate", path)
    elif isinstance(value, dict):
        for key, item in value.items():
            if any(0xD800 <= ord(c) <= 0xDFFF for c in key):
                raise RejectError("lone_surrogate", path)
            _check_strings(item, f"{path}/{_esc(key)}", depth + 1)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_strings(item, f"{path}/{index}", depth + 1)


def _match(pattern: str, segs: tuple[str | int, ...]) -> bool:
    want = pattern.split("/")[1:] if pattern else []
    if len(want) != len(segs):
        return False
    for w, h in zip(want, segs):
        if isinstance(h, int) and not isinstance(h, bool):
            if w != "*":
                return False
        else:
            if w == "*" or _unesc(w) != h:
                return False
    return True


def _apply_grammar(value: Any, segs: tuple[str | int, ...], numeric: dict[str, str]) -> Any:
    grammar = next((g for p, g in numeric.items() if _match(p, segs)), None)
    if isinstance(value, (bool, dict, list)) and grammar is not None:
        raise RejectError("invalid_argument", _render_path(segs))
    if isinstance(value, _Num):
        if grammar is None:
            raise RejectError("undeclared_number", _render_path(segs))
        if grammar != "int53":
            raise RejectError(
                "number_for_string_field"
                if grammar in ("decimal_string", "id_string")
                else "protocol_number_not_digestible",
                _render_path(segs),
            )
        token = value.token
        if not _INT_RE.fullmatch(token):
            raise RejectError("not_int53", _render_path(segs))
        if token == "-0":
            raise RejectError("negative_zero", _render_path(segs))
        number = int(token)
        if abs(number) > INT53:
            raise RejectError("int53_out_of_range", _render_path(segs))
        return number
    if isinstance(value, str):
        if grammar == "decimal_string" and not _DEC_RE.fullmatch(value):
            raise RejectError("not_decimal_string", _render_path(segs))
        if grammar == "id_string" and len(value.encode("utf-8")) > 128:
            raise RejectError("id_too_long", _render_path(segs))
        if grammar == "int53":
            raise RejectError("string_for_number_field", _render_path(segs))
        return value
    if isinstance(value, dict):
        return {k: _apply_grammar(v, segs + (k,), numeric) for k, v in value.items()}
    if isinstance(value, list):
        return [_apply_grammar(v, segs + (i,), numeric) for i, v in enumerate(value)]
    return value


def ingest(raw: bytes | str, numeric: dict[str, str] | None = None) -> dict[str, Any]:
    """Validate raw ``arguments`` bytes or UTF-8 string; return canonical dict."""
    raw_bytes = raw.encode("utf-8") if isinstance(raw, str) else raw
    if len(raw_bytes) > MAX_BYTES:
        raise RejectError("too_large")
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError:
        raise RejectError("invalid_utf8") from None

    def _reject_const(_name: str) -> Any:
        raise RejectError("non_json_constant")

    try:
        value = json.loads(
            text,
            object_pairs_hook=_pairs,
            parse_int=_Num,
            parse_float=_Num,
            parse_constant=_reject_const,
        )
    except RejectError:
        raise
    except (ValueError, RecursionError):
        raise RejectError("malformed_json") from None
    if not isinstance(value, dict):
        raise RejectError("arguments_not_object")
    _check_strings(value, "", 1)
    return _apply_grammar(value, ("input",), numeric or {})


def jcs(value: Any) -> str:
    """RFC 8785 canonical JSON serialization."""
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "[" + ",".join(jcs(v) for v in value) + "]"
    if isinstance(value, dict):
        keys = sorted(value, key=lambda k: k.encode("utf-16-be"))
        return (
            "{"
            + ",".join(json.dumps(k, ensure_ascii=False) + ":" + jcs(value[k]) for k in keys)
            + "}"
        )
    raise TypeError(type(value).__name__)


def digest(operation: str, arguments: dict[str, Any], expected: Any = None) -> str:
    """Compute canonical ``sha256:<hex>`` operation digest."""
    body: dict[str, Any] = {"v": 1, "operation": operation, "arguments": arguments}
    if expected is not None:
        body["expected"] = expected
    return "sha256:" + hashlib.sha256(jcs(body).encode("utf-8")).hexdigest()
