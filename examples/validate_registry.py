"""Validate the authored Registry manifests against the pinned offline profile."""

from __future__ import annotations

import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker

HERE = Path(__file__).resolve().parent
EXAMPLES = (
    "ts-edge-skills-resources",
    "rust-ops-mrtr-tasks",
    "go-gateway-registry",
    "python-apps-a2a",
)


def main() -> None:
    schema = json.loads(
        (HERE.parent / "spec" / "2026-07-28" / "discovery.schema.json").read_text(
            encoding="utf-8"
        )
    )
    # The discovery profile's default root describes a Server Card.
    # Registry server.json is the separate RegistryServer definition in
    # the same document, with the same local reference scope.
    schema["$ref"] = "#/$defs/RegistryServer"
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema, format_checker=FormatChecker())
    for example in EXAMPLES:
        path = HERE / example / "server.json"
        validator.validate(json.loads(path.read_text(encoding="utf-8")))
        print(f"{example}/server.json: valid RegistryServer")


if __name__ == "__main__":
    main()
