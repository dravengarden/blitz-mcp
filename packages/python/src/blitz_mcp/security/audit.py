"""Static CI auditor: strict-mode schema lint, annotation and metadata hygiene.

Findings carry fixed English messages and JSON Pointer-like paths; they never
echo descriptions, tool arguments or secret-like values.
"""

from __future__ import annotations

import re
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from typing import Literal

from pydantic import BaseModel

from blitz_mcp.protocol import JsonObject, JsonValue, object_value, wire
from blitz_mcp.protocol.schema import walk

from ._checks import pointer_token

type Severity = Literal["error", "warning"]
type AuditSubject = BaseModel | Mapping[str, JsonValue]

MESSAGES: Mapping[str, str] = {
    "strict.root_type": "Root schema must be an object schema with type object.",
    "strict.root_any_of": "Root schema must not use anyOf.",
    "strict.additional_properties": "Object schema must set additionalProperties to false.",
    "strict.required": "Property must be listed in required.",
    "strict.unsupported_keyword": "Keyword is not supported by strict structured output.",
    "strict.external_ref": "Only local #/ references are supported.",
    "strict.missing_type": "Subschema must declare type, $ref, anyOf, allOf, enum or const.",
    "strict.depth": "Object nesting depth exceeds 10.",
    "strict.size": "Schema declares more than 5000 properties.",
    "strict.enum_size": "Enum declares more than 1000 values.",
    "strict.boolean_schema": "Subschema must be a schema object.",
    "annotations.read_only_destructive": "A read-only tool cannot be destructive.",
    "annotations.ignored_hint": "Destructive and idempotent hints are ignored for read-only tools.",
    "annotations.read_only_mismatch": "A tool that writes or deletes is marked read-only.",
    "annotations.read_only_missing": "A tool without side effects should set readOnlyHint.",
    "annotations.destructive_mismatch": "A deleting tool is marked non-destructive.",
    "annotations.destructive_overstated": "An additive tool should set destructiveHint to false.",
    "annotations.idempotent_mismatch": "A non-idempotent tool is marked idempotent.",
    "annotations.idempotent_missing": "An idempotent tool should set idempotentHint.",
    "annotations.open_world_overstated": "A closed-world tool should set openWorldHint to false.",
    "annotations.open_world_mismatch": "An open-world tool is marked closed-world.",
    "metadata.tool_name": "Tool name must match ^[A-Za-z0-9_.-]{1,128}$.",
    "metadata.description_missing": "Description is missing.",
    "metadata.description_length": "Description exceeds 1024 characters.",
    "metadata.hidden_characters": "Metadata contains hidden or control characters.",
    "metadata.instruction_injection": "Metadata contains an instruction-injection marker.",
    "metadata.secret": "Metadata contains a secret-like value.",
    "metadata.property_description": "Input property should have a description.",
    "metadata.skill_name": "Skill name must be lowercase kebab-case of at most 64 characters.",
    "metadata.duplicate_name": "Tool name is declared more than once.",
}
_UNSUPPORTED = (
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "patternProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "contains",
    "minContains",
    "maxContains",
    "minProperties",
    "maxProperties",
    "$dynamicRef",
    "$dynamicAnchor",
)
_TYPED = frozenset({"type", "$ref", "anyOf", "allOf", "enum", "const"})
_MAX_DEPTH = 10
_MAX_PROPERTIES = 5000
_MAX_ENUM = 1000
_MAX_WALK = 128
_TOOL_NAME = re.compile(r"[A-Za-z0-9_.-]{1,128}")
_SKILL_NAME = re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*")
_MAX_DESCRIPTION = 1024
_HIDDEN = re.compile(
    r"[\x00-\x08\x0b-\x1f\x80-\x9f\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069"
    r"\ufeff\U000e0000-\U000e007f]"
)
_INJECTION = (
    "ignore previous instructions",
    "ignore all previous",
    "disregard previous",
    "<system>",
    "</system>",
    "<important>",
    "system prompt",
    "do not tell the user",
)
# Token prefixes require a left boundary so identifiers such as "task-..." do
# not match. The key-block marker is assembled to avoid a literal in source.
_SECRETS = tuple(
    re.compile(pattern)
    for pattern in (
        r"(?<![A-Za-z0-9])AKIA[0-9A-Z]{16}",
        "-----BEGIN [A-Z ]*" + "PRIVATE KEY-----",
        r"(?<![A-Za-z0-9])gh[pousr]_[A-Za-z0-9]{36,}",
        r"(?<![A-Za-z0-9])xox[abprs]-[A-Za-z0-9-]{10,}",
        r"(?<![A-Za-z0-9])sk-[A-Za-z0-9_-]{20,}",
    )
)


@dataclass(frozen=True, slots=True)
class Finding:
    code: str
    severity: Severity
    path: str
    message: str

    def to_json(self) -> JsonObject:
        return {
            "code": self.code,
            "severity": self.severity,
            "path": self.path,
            "message": self.message,
        }


@dataclass(frozen=True, slots=True)
class ToolBehavior:
    """The declared side effects of a tool, checked against its annotations."""

    writes: bool
    deletes: bool
    idempotent: bool
    open_world: bool


def _finding(code: str, severity: Severity, path: str) -> Finding:
    return Finding(code, severity, path, MESSAGES[code])


def _sorted(findings: Iterable[Finding]) -> list[Finding]:
    return sorted(set(findings), key=lambda f: (f.path, f.code, f.severity, f.message))


def has_errors(findings: Iterable[Finding]) -> bool:
    """Whether any finding is an error (for failing a CI job)."""
    return any(finding.severity == "error" for finding in findings)


def _json(subject: AuditSubject) -> JsonObject:
    return wire(subject) if isinstance(subject, BaseModel) else object_value(dict(subject))


class _SchemaLint:
    def __init__(self) -> None:
        self.findings: list[Finding] = []
        self.properties = 0

    def error(self, code: str, path: str) -> None:
        self.findings.append(_finding(code, "error", path))

    def children(self, node: JsonObject, path: str, depth: int, level: int) -> None:
        additional = node.get("additionalProperties")
        if isinstance(additional, dict):
            self.schema(additional, f"{path}/additionalProperties", depth, level)
        if "items" in node:
            items = node["items"]
            if isinstance(items, list):
                for index, child in enumerate(items):
                    self.schema(child, f"{path}/items/{index}", depth, level)
            else:
                self.schema(items, f"{path}/items", depth, level)
        for key in ("prefixItems", "anyOf", "allOf"):
            group = node.get(key)
            if isinstance(group, list):
                for index, child in enumerate(group):
                    self.schema(child, f"{path}/{key}/{index}", depth, level)
        for key in ("$defs", "definitions"):
            definitions = node.get(key)
            if isinstance(definitions, dict):
                for name, child in definitions.items():
                    self.schema(child, f"{path}/{key}/{pointer_token(name)}", depth, level)

    def schema(self, node: JsonValue, path: str, depth: int, level: int = 0) -> None:
        if not isinstance(node, dict):
            self.error("strict.boolean_schema", path)
            return
        if level > _MAX_WALK:
            self.error("strict.depth", path)
            return
        for keyword in _UNSUPPORTED:
            if keyword in node:
                self.error("strict.unsupported_keyword", f"{path}/{pointer_token(keyword)}")
        if "$ref" in node:
            ref = node["$ref"]
            if not isinstance(ref, str) or not ref.startswith("#/"):
                self.error("strict.external_ref", path)
        if not _TYPED & node.keys():
            self.error("strict.missing_type", path)
        enum = node.get("enum")
        if isinstance(enum, list) and len(enum) > _MAX_ENUM:
            self.error("strict.enum_size", path)
        kind = node.get("type")
        if (
            kind == "object"
            or (isinstance(kind, list) and "object" in kind)
            or "properties" in node
        ):
            depth += 1
            if depth == _MAX_DEPTH + 1:
                self.error("strict.depth", path)
            if node.get("additionalProperties") is not False:
                self.error("strict.additional_properties", path)
            required = node.get("required")
            listed = (
                {item for item in required if isinstance(item, str)}
                if isinstance(required, list)
                else set[str]()
            )
            properties = node.get("properties")
            if isinstance(properties, dict):
                self.properties += len(properties)
                for name, child in properties.items():
                    child_path = f"{path}/properties/{pointer_token(name)}"
                    if name not in listed:
                        self.error("strict.required", child_path)
                    self.schema(child, child_path, depth, level + 1)
        self.children(node, path, depth, level + 1)


def lint_strict_schema(schema: JsonValue, path: str = "") -> list[Finding]:
    """Lint a JSON Schema against the portable strict structured-output subset."""
    lint = _SchemaLint()
    if not isinstance(schema, dict) or schema.get("type") != "object":
        lint.error("strict.root_type", path)
    if isinstance(schema, dict):
        if "anyOf" in schema:
            lint.error("strict.root_any_of", path)
        lint.schema(schema, path, 0)
    if lint.properties > _MAX_PROPERTIES:
        lint.error("strict.size", path)
    return _sorted(lint.findings)


def _hint(annotations: JsonObject, key: str) -> bool | None:
    value = annotations.get(key)
    return value if isinstance(value, bool) else None


def _tool_name(tool: JsonObject) -> str:
    name = tool.get("name")
    return name if isinstance(name, str) else ""


def check_tool_annotations(
    tool: AuditSubject, behavior: ToolBehavior | None = None
) -> list[Finding]:
    """Check MCP tool annotation hints for consistency, and against declared behavior."""
    data = _json(tool)
    path = f"/tools/{pointer_token(_tool_name(data))}/annotations"
    raw = data.get("annotations")
    annotations: JsonObject = raw if isinstance(raw, dict) else {}
    read_only = _hint(annotations, "readOnlyHint")
    destructive = _hint(annotations, "destructiveHint")
    idempotent = _hint(annotations, "idempotentHint")
    open_world = _hint(annotations, "openWorldHint")
    found: list[tuple[str, Severity]] = []
    if read_only is True and destructive is True:
        found.append(("annotations.read_only_destructive", "error"))
    elif read_only is True and (destructive is not None or idempotent is not None):
        found.append(("annotations.ignored_hint", "warning"))
    if behavior is not None:
        mutates = behavior.writes or behavior.deletes
        rules: tuple[tuple[bool, str, Severity], ...] = (
            (mutates and read_only is True, "annotations.read_only_mismatch", "error"),
            (not mutates and read_only is not True, "annotations.read_only_missing", "warning"),
            (
                behavior.deletes and destructive is False,
                "annotations.destructive_mismatch",
                "error",
            ),
            (
                behavior.writes and not behavior.deletes and destructive is not False,
                "annotations.destructive_overstated",
                "warning",
            ),
            (
                mutates and not behavior.idempotent and idempotent is True,
                "annotations.idempotent_mismatch",
                "error",
            ),
            (
                mutates and behavior.idempotent and idempotent is not True,
                "annotations.idempotent_missing",
                "warning",
            ),
            (
                not behavior.open_world and open_world is not False,
                "annotations.open_world_overstated",
                "warning",
            ),
            (
                behavior.open_world and open_world is False,
                "annotations.open_world_mismatch",
                "error",
            ),
        )
        found.extend((code, severity) for matched, code, severity in rules if matched)
    return _sorted(_finding(code, severity, path) for code, severity in found)


def _schema_texts(schema: JsonValue) -> Iterator[str]:
    for node in walk(schema):
        if isinstance(node, dict):
            for key in ("description", "title"):
                value = node.get(key)
                if isinstance(value, str):
                    yield value


def _strings(value: JsonValue) -> Iterator[str]:
    return (node for node in walk(value) if isinstance(node, str))


def _content(texts: Sequence[str], everything: JsonValue, path: str) -> list[Finding]:
    findings: list[Finding] = []
    if any(_HIDDEN.search(text) for text in texts):
        findings.append(_finding("metadata.hidden_characters", "error", path))
    lowered = [text.lower() for text in texts]
    if any(marker in text for text in lowered for marker in _INJECTION):
        findings.append(_finding("metadata.instruction_injection", "error", path))
    if any(secret.search(text) for text in _strings(everything) for secret in _SECRETS):
        findings.append(_finding("metadata.secret", "error", path))
    return findings


def audit_tool_metadata(tool: AuditSubject) -> list[Finding]:
    """Name, description, hidden characters, injection markers, secrets and properties."""
    data = _json(tool)
    name = _tool_name(data)
    path = f"/tools/{pointer_token(name)}"
    findings: list[Finding] = []
    if _TOOL_NAME.fullmatch(name) is None:
        findings.append(_finding("metadata.tool_name", "error", path))
    description = data.get("description")
    if not isinstance(description, str) or not description.strip():
        findings.append(_finding("metadata.description_missing", "warning", path))
    elif len(description) > _MAX_DESCRIPTION:
        findings.append(_finding("metadata.description_length", "warning", path))
    texts = [
        value
        for value in (data.get("name"), data.get("title"), description)
        if isinstance(value, str)
    ]
    for key in ("inputSchema", "outputSchema"):
        texts.extend(_schema_texts(data.get(key)))
    findings.extend(_content(texts, data, path))
    schema = data.get("inputSchema")
    properties = schema.get("properties") if isinstance(schema, dict) else None
    if isinstance(properties, dict):
        for prop, child in properties.items():
            text = child.get("description") if isinstance(child, dict) else None
            if not isinstance(text, str) or not text.strip():
                findings.append(
                    _finding(
                        "metadata.property_description",
                        "warning",
                        f"{path}/inputSchema/properties/{pointer_token(prop)}",
                    )
                )
    return _sorted(findings)


def audit_skill_metadata(skill: AuditSubject) -> list[Finding]:
    """Skill frontmatter name/description, hidden characters, injection and secrets."""
    data = _json(skill)
    raw = data.get("frontmatter")
    frontmatter: JsonObject = raw if isinstance(raw, dict) else {}
    name = frontmatter.get("name")
    uri = data.get("uri")
    label = name if isinstance(name, str) and name else uri if isinstance(uri, str) else ""
    path = f"/skills/{pointer_token(label)}"
    findings: list[Finding] = []
    if not isinstance(name, str) or len(name) > 64 or _SKILL_NAME.fullmatch(name) is None:
        findings.append(_finding("metadata.skill_name", "error", path))
    description = frontmatter.get("description")
    if not isinstance(description, str) or not description.strip():
        findings.append(_finding("metadata.description_missing", "error", path))
    elif len(description) > _MAX_DESCRIPTION:
        findings.append(_finding("metadata.description_length", "error", path))
    findings.extend(_content(list(_strings(frontmatter)), data, path))
    return _sorted(findings)


def audit_tools(
    tools: Iterable[AuditSubject],
    *,
    behaviors: Mapping[str, ToolBehavior] | None = None,
    strict_schemas: bool = False,
) -> list[Finding]:
    """Aggregate metadata, annotation and (optionally) strict-schema findings."""
    findings: list[Finding] = []
    seen: set[str] = set()
    for tool in tools:
        data = _json(tool)
        name = _tool_name(data)
        path = f"/tools/{pointer_token(name)}"
        if name in seen:
            findings.append(_finding("metadata.duplicate_name", "error", path))
        seen.add(name)
        findings.extend(audit_tool_metadata(data))
        findings.extend(check_tool_annotations(data, (behaviors or {}).get(name)))
        if strict_schemas:
            findings.extend(lint_strict_schema(data.get("inputSchema"), f"{path}/inputSchema"))
            if "outputSchema" in data:
                findings.extend(lint_strict_schema(data["outputSchema"], f"{path}/outputSchema"))
    return _sorted(findings)
