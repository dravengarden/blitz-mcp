"""All 220 vectors across the nine suites, and every canonical suite digest."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import cast

import anyio
import pytest
from conformance_adapters import BEHAVIORS, refused, runtime_valid
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry, Resource
from referencing.jsonschema import Schema, SchemaRegistry

from blitz_mcp.protocol import (
    JsonObject,
    JsonValue,
    PolicyError,
    boolean,
    canonical_bytes,
    json_digest,
    loads,
    object_value,
    objects,
    string,
)
from blitz_mcp.protocol.schema import ApplicationValidator, pointer

ROOT = Path(__file__).resolve().parents[3]
CONFORMANCE = ROOT / "conformance"
SPEC = ROOT / "spec"
SCHEMA_BASE = "https://blitz.example/spec/"
SUITES = {
    "skills": 35,
    "resources": 30,
    "discovery": 27,
    "mrtr": 15,
    "tasks": 20,
    "observability": 7,
    "ui": 9,
    "security": 18,
    "experimental-2027-03-30": 59,
}


@dataclass(frozen=True, slots=True)
class Case:
    suite: str
    id: str
    operation: str
    document: JsonObject

    @property
    def name(self) -> str:
        return f"{self.suite}/{self.id}"


def _cases() -> list[Case]:
    vectors: list[Case] = []
    for suite, count in SUITES.items():
        doc = object_value(
            loads((CONFORMANCE / suite / "vectors.json").read_bytes(), canonical_subset=True)
        )
        entries = objects(doc["vectors"])
        assert doc["version"] == 1
        assert doc["experimental"] is (suite == "experimental-2027-03-30")
        assert doc["protocolVersion"] == ("2027-03-30" if doc["experimental"] else "2026-07-28")
        assert len(entries) == count
        ids = {string(item["id"]) for item in entries}
        assert len(ids) == count
        vectors.extend(
            Case(suite, string(item["id"]), string(item["operation"]), item) for item in entries
        )
    assert len(vectors) == 220
    return vectors


class SchemaCorpus:
    """Resolve only the repository's actual named schemas, offline."""

    def __init__(self) -> None:
        resources: list[tuple[str, Resource[Schema]]] = []
        for file in sorted(SPEC.rglob("*.schema.json")):
            schema = object_value(loads(file.read_bytes()))
            Draft202012Validator.check_schema(schema)
            resources.append(
                (
                    SCHEMA_BASE + file.relative_to(SPEC).as_posix(),
                    Resource.from_contents(cast("Schema", schema)),
                )
            )
        self._registry: SchemaRegistry = Registry[Schema]().with_resources(resources)
        self._formats = FormatChecker()

    def valid(self, schema: str, value: JsonValue) -> bool:
        validator = cast(
            "ApplicationValidator",
            Draft202012Validator(
                {"$ref": SCHEMA_BASE + schema},
                registry=self._registry,
                format_checker=self._formats,
            ),
        )
        return validator.is_valid(value)


@pytest.fixture(scope="session")
def schemas() -> SchemaCorpus:
    return SchemaCorpus()


async def evaluate(case: Case, schemas: SchemaCorpus) -> JsonValue:
    if case.operation == "schema":
        schema = string(case.document["schema"])
        valid = schemas.valid(schema, case.document["input"])
        assert runtime_valid(schema, case.document["input"]) in (None, valid), case.name
        return valid
    assert case.operation in BEHAVIORS, case.operation
    try:
        return await BEHAVIORS[case.operation](object_value(case.document["input"]))
    except PolicyError as exc:
        return refused(exc.reason)


@pytest.mark.parametrize("case", _cases(), ids=lambda case: case.name)
def test_vector(case: Case, schemas: SchemaCorpus) -> None:
    actual = anyio.run(evaluate, case, schemas)
    # Canonical comparison checks complete JSON equality, including integer/bool
    # identity, array order, object members, and raw UTF-8 string values.
    assert canonical_bytes(actual) == canonical_bytes(case.document["expected"]), (
        case.name,
        actual,
        case.document["expected"],
    )
    checked = {**case.document, "expected": actual}
    for check in objects(case.document.get("checks", [])):
        schema, target = string(check["schema"]), pointer(checked, string(check["target"]))
        assert schemas.valid(schema, target) is boolean(check["valid"])
        assert runtime_valid(schema, target) in (None, boolean(check["valid"]))


def _digests() -> list[tuple[str, str]]:
    index = object_value(loads((CONFORMANCE / "digests.json").read_bytes(), canonical_subset=True))
    assert index["algorithm"] == "sha256"
    assert index["canonicalization"] == "blitz-conformance-json-v1"
    files = object_value(index["files"])
    # CodeAct is implemented in TypeScript and Rust only.
    del files["codeact/vectors.json"]
    assert set(files) == {f"{suite}/vectors.json" for suite in SUITES}
    return [(file, string(digest)) for file, digest in sorted(files.items())]


@pytest.mark.parametrize(("file", "expected"), _digests(), ids=[file for file, _ in _digests()])
def test_canonical_digest(file: str, expected: str) -> None:
    assert json_digest(loads((CONFORMANCE / file).read_bytes(), canonical_subset=True)) == expected
