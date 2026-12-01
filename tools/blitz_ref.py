"""Reference implementation of Blitz raw-ingress validation and digests (P0).

Standard library only. This is the executable reading of spec/digest/v1.md
used to generate and check the encoding vectors; host implementations must
agree with it on every vector.
"""

from __future__ import annotations

import hashlib
import json
import re

MAX_BYTES = 1 << 20
MAX_DEPTH = 64
INT53 = (1 << 53) - 1
_INT_RE = re.compile(r"-?(0|[1-9][0-9]*)")
_DEC_RE = re.compile(r"-?(0|[1-9][0-9]*)(\.[0-9]+)?")


class Reject(Exception):
    """Raw input refused; ``code`` is the stable reason."""

    def __init__(self, code: str, path: str = ""):
        super().__init__(f"{code} at {path or '/'}")
        self.code = code
        self.path = path


class Num:
    """A JSON number kept as its literal token until its grammar is known."""

    __slots__ = ("token",)

    def __init__(self, token: str):
        self.token = token


def _pairs(pairs):
    seen = set()
    for key, _ in pairs:
        if key in seen:
            raise Reject("duplicate_key")
        seen.add(key)
    return dict(pairs)


def _check_strings(value, path, depth):
    if depth > MAX_DEPTH:
        raise Reject("too_deep", path)
    if isinstance(value, str):
        if any(0xD800 <= ord(c) <= 0xDFFF for c in value):
            raise Reject("lone_surrogate", path)
    elif isinstance(value, dict):
        for key, item in value.items():
            if any(0xD800 <= ord(c) <= 0xDFFF for c in key):
                raise Reject("lone_surrogate", path)
            _check_strings(item, f"{path}/{_esc(key)}", depth + 1)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            _check_strings(item, f"{path}/{index}", depth + 1)


def _esc(segment: str) -> str:
    return segment.replace("~", "~0").replace("/", "~1")


def _unesc(segment: str) -> str:
    return segment.replace("~1", "/").replace("~0", "~")


def _render_path(segs: tuple[str | int, ...]) -> str:
    return "".join(f"/{s if isinstance(s, int) else _esc(s)}" for s in segs)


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


def _apply_grammar(value, segs: tuple[str | int, ...], numeric):
    grammar = next((g for p, g in numeric.items() if _match(p, segs)), None)
    if isinstance(value, (bool, dict, list)) and grammar is not None:
        raise Reject("invalid_argument", _render_path(segs))
    if isinstance(value, Num):
        if grammar is None:
            raise Reject("undeclared_number", _render_path(segs))
        if grammar != "int53":
            raise Reject(
                "number_for_string_field" if grammar in ("decimal_string", "id_string") else "protocol_number_not_digestible",
                _render_path(segs),
            )
        token = value.token
        if not _INT_RE.fullmatch(token):
            raise Reject("not_int53", _render_path(segs))
        if token == "-0":
            raise Reject("negative_zero", _render_path(segs))
        number = int(token)
        if abs(number) > INT53:
            raise Reject("int53_out_of_range", _render_path(segs))
        return number
    if isinstance(value, str):
        if grammar == "decimal_string" and not _DEC_RE.fullmatch(value):
            raise Reject("not_decimal_string", _render_path(segs))
        if grammar == "id_string" and len(value.encode()) > 128:
            raise Reject("id_too_long", _render_path(segs))
        if grammar == "int53":
            raise Reject("string_for_number_field", _render_path(segs))
        return value
    if isinstance(value, dict):
        return {k: _apply_grammar(v, segs + (k,), numeric) for k, v in value.items()}
    if isinstance(value, list):
        return [_apply_grammar(v, segs + (i,), numeric) for i, v in enumerate(value)]
    return value


def ingest(raw: bytes, numeric: dict[str, str]) -> dict:
    """Validate raw ``arguments`` bytes; return canonical arguments or raise Reject."""
    if len(raw) > MAX_BYTES:
        raise Reject("too_large")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        raise Reject("invalid_utf8") from None
    try:
        value = json.loads(
            text,
            object_pairs_hook=_pairs,
            parse_int=Num,
            parse_float=Num,
            parse_constant=lambda name: (_ for _ in ()).throw(Reject("non_json_constant")),
        )
    except Reject:
        raise
    except (ValueError, RecursionError):
        raise Reject("malformed_json") from None
    if not isinstance(value, dict):
        raise Reject("arguments_not_object")
    _check_strings(value, "", 1)
    return _apply_grammar(value, ("input",), numeric)


def jcs(value) -> str:
    """RFC 8785 serialization for the value domain accepted by ``ingest``."""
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
        return "{" + ",".join(json.dumps(k, ensure_ascii=False) + ":" + jcs(value[k]) for k in keys) + "}"
    raise TypeError(type(value).__name__)


def digest(operation: str, arguments: dict, expected=None) -> str:
    body = {"v": 1, "operation": operation, "arguments": arguments}
    if expected is not None:
        body["expected"] = expected
    return "sha256:" + hashlib.sha256(jcs(body).encode("utf-8")).hexdigest()
