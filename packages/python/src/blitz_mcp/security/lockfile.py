"""Local SHA-256 pins over canonical snapshots of tools, Server Cards and skills.

A changed, missing or unexpected pin fails closed; nothing here refreshes a pin.
"""

from __future__ import annotations

import re
from collections.abc import Mapping
from dataclasses import dataclass, field
from typing import Literal, cast

from blitz_mcp.protocol import JsonObject, JsonValue, PolicyError, json_digest

TOOLS_LIST_PIN = "tools/list"
SERVER_CARD_PIN = "server-card"
SKILLS_MANIFEST_PIN = "skills/manifest"
_PIN = re.compile(r"sha256:[0-9a-f]{64}")


def _checked_pins(version: object, pins: object) -> dict[str, str] | None:
    if type(version) is not int or version != 1 or not isinstance(pins, Mapping):
        return None
    entries = cast("Mapping[object, object]", pins)
    checked: dict[str, str] = {}
    for key, value in entries.items():
        if not isinstance(key, str) or not isinstance(value, str) or not _PIN.fullmatch(value):
            return None
        checked[key] = value
    return checked


@dataclass(frozen=True, slots=True)
class Lockfile:
    """``{"version": 1, "pins": {key: "sha256:<hex>"}}``; invalid values are refused."""

    pins: Mapping[str, str] = field(hash=False)
    version: Literal[1] = 1

    def __post_init__(self) -> None:
        pins = _checked_pins(self.version, self.pins)
        if pins is None:
            raise PolicyError("invalid_lockfile")
        object.__setattr__(self, "pins", pins)

    def to_json(self) -> JsonObject:
        return {"version": self.version, "pins": dict(self.pins)}


def parse_lockfile(value: JsonValue) -> Lockfile:
    """Decode a lockfile document; refuse with ``invalid_lockfile``."""
    if not isinstance(value, dict) or set(value) != {"version", "pins"}:
        raise PolicyError("invalid_lockfile")
    pins = value["pins"]
    if type(value["version"]) is not int or value["version"] != 1 or not isinstance(pins, dict):
        raise PolicyError("invalid_lockfile")
    if not all(isinstance(digest, str) for digest in pins.values()):
        raise PolicyError("invalid_lockfile")
    return Lockfile({key: str(digest) for key, digest in pins.items()})


def snapshot_digest(value: JsonValue) -> str:
    """``sha256:`` + hex SHA-256 of the blitz-conformance-json-v1 canonical bytes."""
    return json_digest(value)


def _digest(value: JsonValue) -> str | None:
    try:
        return snapshot_digest(value)
    except ValueError:
        return None


def create_lockfile(snapshots: Mapping[str, JsonValue]) -> Lockfile:
    """Pin every snapshot; refuse with ``invalid_snapshot`` if one is not canonical."""
    pins: dict[str, str] = {}
    for key, value in snapshots.items():
        digest = _digest(value)
        if digest is None:
            raise PolicyError("invalid_snapshot")
        pins[key] = digest
    return Lockfile(pins)


@dataclass(frozen=True, slots=True)
class LockfileVerification:
    ok: bool
    changed: tuple[str, ...] = ()

    @property
    def reason(self) -> str | None:
        return None if self.ok else "digest_mismatch"

    def to_json(self) -> JsonObject:
        if self.ok:
            return {"ok": True}
        return {"ok": False, "reason": "digest_mismatch", "changed": list(self.changed)}


def _lockfile(lockfile: Lockfile | JsonValue) -> Lockfile:
    return lockfile if isinstance(lockfile, Lockfile) else parse_lockfile(lockfile)


def verify_lockfile(
    lockfile: Lockfile | JsonValue, snapshots: Mapping[str, JsonValue]
) -> LockfileVerification:
    """Compare pins to snapshots; changed keys are missing, extra or different pins."""
    pins = _lockfile(lockfile).pins
    actual = {key: _digest(value) for key, value in snapshots.items()}
    changed = sorted(
        key
        for key in pins.keys() | actual.keys()
        if key not in pins or actual.get(key) is None or pins[key] != actual[key]
    )
    return LockfileVerification(not changed, tuple(changed))


def verify_snapshot(lockfile: Lockfile | JsonValue, key: str, snapshot: JsonValue) -> None:
    """Incrementally check one snapshot; refuse with ``digest_mismatch``."""
    pin = _lockfile(lockfile).pins.get(key)
    if pin is None or pin != _digest(snapshot):
        raise PolicyError("digest_mismatch")
