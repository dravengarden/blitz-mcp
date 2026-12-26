#!/usr/bin/env python3
"""Validate Blitz v2 profile schemas and deterministic, synthetic fixtures.

Run in the pinned Nix shell. All checks are offline; protocol calls, OAuth,
signature verification, transfers and model inference are not performed.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import ipaddress
import json
import math
import os
import re
import sys
from pathlib import Path
from typing import Any
from urllib.parse import quote, unquote, urldefrag, urljoin, urlsplit

import uritemplate
import yaml
from check_knowledge import FORBIDDEN_PATTERNS
from jsonschema import Draft202012Validator, FormatChecker
from jsonschema.exceptions import SchemaError
from referencing import Registry, Resource

ROOT = Path(__file__).resolve().parent.parent
STABLE = "2026-07-28"
PREVIEW = "2027-03-30"
EXPERIMENTAL = "experimental/" + PREVIEW
EXPERIMENTAL_SUITE = "experimental-" + PREVIEW
SCHEMA_BASE = "https://blitz.example/spec/"
DIALECT = "https://json-schema.org/draft/2020-12/schema"
NS = "io.modelcontextprotocol/"
SUITES = (
    "skills",
    "resources",
    "discovery",
    "mrtr",
    "tasks",
    "observability",
    "ui",
    "security",
    "codeact",
    EXPERIMENTAL_SUITE,
)
# Outcomes of these suites are checked by the SDKs that implement them, not here.
CODEACT = "codeact"
CODEACT_OPERATIONS = {
    "failure",
    "catalog",
    "help",
    "symbol",
    "arguments",
    "program",
    "run",
}
FAILURE_KEYS = {
    "code",
    "symbol",
    "invalid_field",
    "message",
    "valid_options",
    "expected_signature",
    "hint",
}
# Their wording belongs to a parser or a schema validator, so a vector omits it.
UNWORDED_CODES = {"syntax_error", "unsupported_syntax", "invalid_argument"}
MAX_SAFE_INTEGER = 2**53 - 1
MAX_SKILL_FILES = 512
MAX_SKILL_BYTES = 16 * 1024 * 1024
FORMATS = FormatChecker()
DRAFT_EXTENSIONS = {
    NS + name for name in ("files", "interceptors", "events", "variants", "filesystems")
}
JsonObject = dict[str, Any]


class CheckFailure(ValueError):
    """A safe, bounded diagnostic; never include fixture contents."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise CheckFailure(message)


def unique_object(pairs: list[tuple[str, Any]]) -> JsonObject:
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def reject_constant(_value: str) -> Any:
    raise CheckFailure("non-finite JSON number")


def load_json(path: Path) -> Any:
    try:
        return json.loads(
            path.read_text(encoding="utf-8"),
            object_pairs_hook=unique_object,
            parse_constant=reject_constant,
        )
    except json.JSONDecodeError as error:
        raise CheckFailure(
            f"invalid JSON at line {error.lineno}, column {error.colno}"
        ) from None


def check_canonical_value(value: Any) -> None:
    """Use an interoperable subset of JSON: ASCII keys, scalar strings, int53."""
    if isinstance(value, dict):
        for key, item in value.items():
            require(isinstance(key, str) and key.isascii(), "non-ASCII JSON key")
            check_canonical_value(item)
    elif isinstance(value, list):
        for item in value:
            check_canonical_value(item)
    elif isinstance(value, str):
        require(
            not any(0xD800 <= ord(ch) <= 0xDFFF for ch in value),
            "invalid Unicode scalar",
        )
    elif type(value) is int:
        require(abs(value) <= MAX_SAFE_INTEGER, "integer outside interoperable range")
    else:
        require(value is None or type(value) is bool, "unsupported JSON number or type")


def canonical_bytes(value: Any) -> bytes:
    check_canonical_value(value)
    return json.dumps(
        value,
        sort_keys=True,
        ensure_ascii=False,
        separators=(",", ":"),
        allow_nan=False,
    ).encode("utf-8")


def check_frontmatter_value(value: Any) -> None:
    """Require JSON-compatible YAML without narrowing valid skill metadata."""
    if isinstance(value, dict):
        for key, item in value.items():
            require(isinstance(key, str), "non-string frontmatter key")
            check_frontmatter_value(key)
            check_frontmatter_value(item)
    elif isinstance(value, list):
        for item in value:
            check_frontmatter_value(item)
    elif type(value) is float:
        require(math.isfinite(value), "non-finite frontmatter number")
    elif isinstance(value, str):
        require(
            not any(0xD800 <= ord(ch) <= 0xDFFF for ch in value),
            "invalid Unicode scalar",
        )
    else:
        require(
            value is None or type(value) in (int, bool), "non-JSON frontmatter value"
        )


def frontmatter_bytes(value: Any) -> bytes:
    # This comparison is local to a skill directory, not a vector digest.
    check_frontmatter_value(value)
    return json.dumps(
        value,
        sort_keys=True,
        ensure_ascii=False,
        separators=(",", ":"),
        allow_nan=False,
    ).encode("utf-8")


def sha256(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def json_digest(value: Any) -> str:
    return sha256(canonical_bytes(value))


def pointer(value: Any, fragment: str) -> Any:
    """Resolve a local JSON Pointer; no network or filesystem access."""
    if not fragment:
        return value
    require(fragment.startswith("/"), "expected a JSON Pointer")
    for token in fragment[1:].split("/"):
        key = token.replace("~1", "/").replace("~0", "~")
        if isinstance(value, list):
            require(bool(re.fullmatch(r"0|[1-9][0-9]*", key)), "invalid array index")
            value = value[int(key)]
        else:
            value = value[key]
    return value


def walk_json(value: Any):
    yield value
    if isinstance(value, dict):
        for item in value.values():
            yield from walk_json(item)
    elif isinstance(value, list):
        for item in value:
            yield from walk_json(item)


# Reuse the repository's known-private-identifier and credential patterns;
# augment them with source/fixture host and local-path checks.
EXTRA_PATTERNS = (
    ("local-account-path", re.compile(r"(?:/home/|/Users/|/srv/)[A-Za-z0-9_.-]+/")),
    (
        "private-domain",
        re.compile(r"\b[A-Za-z0-9-]+\.(?:internal|local|lan|corp)\b", re.IGNORECASE),
    ),
    ("bearer-credential", re.compile(r"\b(?:Bearer|Basic)\s+[A-Za-z0-9_+/=-]{24,}\b")),
    (
        "jwt-credential",
        re.compile(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b"),
    ),
)
PUBLIC_SOURCE_HOSTS = {
    "github.com",
    "json-schema.org",
    "modelcontextprotocol.io",
    "static.modelcontextprotocol.io",
    "blog.modelcontextprotocol.io",
    "tasks.extensions.modelcontextprotocol.io",
    "skills.extensions.modelcontextprotocol.io",
    "datatracker.ietf.org",
    "www.ietf.org",
    "www.rfc-editor.org",
    "opentelemetry.io",
    "www.w3.org",
    "agentskills.io",
}
EXAMPLE_DOMAINS = (
    "example.com",
    "example.net",
    "example.org",
    "example",
    "test",
    "invalid",
)
DOCUMENTATION_NETWORKS = tuple(
    ipaddress.ip_network(network)
    for network in (
        "192.0.2.0/24",
        "198.51.100.0/24",
        "203.0.113.0/24",
    )
)
HTTP_HOST = re.compile(r"\bhttps?://([A-Za-z0-9.-]+)(?::[0-9]+)?", re.IGNORECASE)
EMAIL_HOST = re.compile(r"\b[A-Za-z0-9_.+-]+@([A-Za-z0-9.-]+\.[A-Za-z]{2,})\b")
IP_LITERAL = re.compile(r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b")


def permitted_host(host: str) -> bool:
    host = host.lower().rstrip(".")
    if host in PUBLIC_SOURCE_HOSTS:
        return True
    return any(
        host == suffix or host.endswith("." + suffix) for suffix in EXAMPLE_DOMAINS
    )


def hygiene(text: str) -> None:
    require(
        not any(ord(ch) < 32 and ch not in "\n\r\t" for ch in text),
        "unexpected control bytes",
    )
    for label, pattern in (*FORBIDDEN_PATTERNS, *EXTRA_PATTERNS):
        require(
            pattern.search(text) is None, f"public-repo hygiene: {label} (redacted)"
        )
    for pattern in (HTTP_HOST, EMAIL_HOST):
        for match in pattern.finditer(text):
            require(
                permitted_host(match.group(1)),
                "public-repo hygiene: non-example host (redacted)",
            )
    for match in IP_LITERAL.finditer(text):
        try:
            address = ipaddress.ip_address(match.group())
        except ValueError:
            continue
        require(
            any(address in network for network in DOCUMENTATION_NETWORKS),
            "public-repo hygiene: non-documentation IP address (redacted)",
        )


def scan_published(root: Path) -> int:
    count = 0
    for directory in ("spec", "conformance"):
        base = root / directory
        require(
            base.is_dir() and not base.is_symlink(), f"missing or linked {directory}/"
        )
        for path in sorted(base.rglob("*")):
            # Python's own cache is not a published artifact.
            if "__pycache__" in path.relative_to(base).parts:
                continue
            require(not path.is_symlink(), f"{directory}/ contains a symlink")
            if path.is_dir():
                continue
            require(path.is_file(), f"{directory}/ contains a non-regular file")
            hygiene(path.relative_to(root).as_posix())
            require(
                path.suffix in {".json", ".md", ".py"},
                f"{directory}/ contains an unexpected artifact type",
            )
            hygiene(path.read_text(encoding="utf-8"))
            if path.suffix == ".json":
                # Also check decoded data, including JSON escapes used in keys and values.
                hygiene(
                    json.dumps(load_json(path), ensure_ascii=False, allow_nan=False)
                )
            count += 1
    return count


class SchemaCatalog:
    """Offline Draft 2020-12 validation and reference/era checks."""

    def __init__(self, spec: Path):
        self.schemas: dict[str, JsonObject] = {}
        schemas = sorted(spec.rglob("*.json"))
        require(bool(schemas), "no schema documents found")
        require(
            {"uri", "uri-template", "date-time"} <= set(FORMATS.checkers),
            "install schema format checkers from the pinned Nix shell",
        )
        for path in schemas:
            relative = path.relative_to(spec).as_posix()
            schema = load_json(path)
            require(
                isinstance(schema, dict) and schema.get("$schema") == DIALECT,
                f"{relative}: expected Draft 2020-12",
            )
            require(
                schema.get("$id") == SCHEMA_BASE + relative,
                f"{relative}: incorrect schema ID",
            )
            try:
                Draft202012Validator.check_schema(schema)
            except SchemaError:
                raise CheckFailure(f"{relative}: invalid JSON Schema") from None
            self.schemas[schema["$id"]] = schema

        self.registry = Registry().with_resources(
            (uri, Resource.from_contents(schema))
            for uri, schema in self.schemas.items()
        )
        for uri, schema in self.schemas.items():
            for node in walk_json(schema):
                if not isinstance(node, dict):
                    continue
                require(
                    node is schema or "$id" not in node,
                    "nested schema IDs are not supported",
                )
                require(
                    "$dynamicRef" not in node,
                    "dynamic references are not supported in shared schemas",
                )
                if "$ref" in node:
                    self.resolve(
                        urljoin(uri, node["$ref"]), stable=EXPERIMENTAL not in uri
                    )

    def resolve(self, uri: str, *, stable: bool) -> Any:
        document, fragment = urldefrag(uri)
        require(
            not stable or EXPERIMENTAL not in document,
            "stable schema depends on experimental schema",
        )
        require(document in self.schemas, "unknown or non-local schema reference")
        try:
            resolved = pointer(self.schemas[document], unquote(fragment))
        except (CheckFailure, KeyError, IndexError, TypeError):
            raise CheckFailure("unresolved schema fragment") from None
        require(
            isinstance(resolved, (dict, bool)), "reference does not target a schema"
        )
        return resolved

    def valid(self, schema: str, value: Any, *, experimental: bool = False) -> bool:
        uri = SCHEMA_BASE + schema
        self.resolve(uri, stable=not experimental)
        validator = Draft202012Validator(
            {"$schema": DIALECT, "$ref": uri},
            registry=self.registry,
            format_checker=FORMATS,
        )
        return validator.is_valid(value)

    def assert_valid(
        self, schema: str, value: Any, *, experimental: bool = False
    ) -> None:
        require(
            self.valid(schema, value, experimental=experimental), f"invalid {schema}"
        )


def stable_schema(module: str, name: str) -> str:
    return f"{STABLE}/{module}.schema.json#/$defs/{name}"


def preview_schema(module: str, name: str) -> str:
    return f"{EXPERIMENTAL}/{module}.schema.json#/$defs/{name}"


def embedded_schema_valid(schema: Any) -> bool:
    """Check the fixture's application JSON schema, without resolving external refs."""
    try:
        Draft202012Validator.check_schema(schema)
    except SchemaError:
        return False
    for node in walk_json(schema):
        if isinstance(node, dict) and "$ref" in node:
            if not node["$ref"].startswith("#/"):
                return False
            try:
                pointer(schema, node["$ref"][1:])
            except (CheckFailure, KeyError, IndexError, TypeError):
                return False
    return True


def success(**fields: Any) -> JsonObject:
    return {"ok": True, **fields}


def refusal(reason: str) -> JsonObject:
    return {"ok": False, "reason": reason}


# Skills: the reference checks are local byte/metadata operations, not a host.
class FrontmatterLoader(yaml.SafeLoader):
    """Safe YAML loader with duplicate and non-string key rejection."""


FrontmatterLoader.yaml_implicit_resolvers = {
    initial: [
        (tag, pattern)
        for tag, pattern in resolvers
        if tag not in {"tag:yaml.org,2002:bool", "tag:yaml.org,2002:timestamp"}
    ]
    for initial, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
}
FrontmatterLoader.add_implicit_resolver(
    "tag:yaml.org,2002:bool",
    re.compile(r"^(?:true|True|TRUE|false|False|FALSE)$"),
    list("tTfF"),
)


def yaml_mapping(loader: FrontmatterLoader, node: yaml.MappingNode) -> JsonObject:
    result = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=True)
        require(isinstance(key, str), "frontmatter key must be a string")
        require(key not in result, "duplicate frontmatter key")
        result[key] = loader.construct_object(value_node, deep=True)
    return result


FrontmatterLoader.add_constructor("tag:yaml.org,2002:map", yaml_mapping)


def parse_frontmatter(raw: bytes, directory: str, catalog: SchemaCatalog) -> JsonObject:
    lines = raw.decode("utf-8").splitlines()
    require(bool(lines) and lines[0] == "---", "missing frontmatter")
    try:
        end = lines.index("---", 1)
        data = yaml.load("\n".join(lines[1:end]), Loader=FrontmatterLoader)
        # YAML's richer types must not be silently stringified or discarded.
        check_frontmatter_value(data)
        catalog.assert_valid(stable_schema("skills", "Frontmatter"), data)
    except (ValueError, TypeError, yaml.YAMLError, RecursionError):
        raise CheckFailure("invalid frontmatter") from None
    require(data["name"] == directory, "skill name does not match its directory")
    return data


def safe_relative(path: str) -> bool:
    return all(part not in ("", ".", "..") for part in path.split("/")) and not any(
        c in path for c in ("\\", "\x00")
    )


def skill_uri(skill_path: str, file_path: str) -> str:
    require(
        safe_relative(skill_path) and safe_relative(file_path), "invalid skill path"
    )
    return "skill://" + quote(skill_path + "/" + file_path, safe="/-._~")


def skill_entry(
    skill_path: str, files: dict[str, bytes], catalog: SchemaCatalog
) -> JsonObject:
    require(safe_relative(skill_path), "invalid skill path")
    require("SKILL.md" in files, "missing SKILL.md")
    require(len(files) <= MAX_SKILL_FILES, "skill file count exceeds limit")
    require(
        sum(map(len, files.values())) <= MAX_SKILL_BYTES,
        "skill byte size exceeds limit",
    )
    frontmatter = parse_frontmatter(
        files["SKILL.md"], skill_path.split("/")[-1], catalog
    )
    resources = [
        {"uri": skill_uri(skill_path, path), "size": len(raw), "digest": sha256(raw)}
        for path, raw in files.items()
    ]
    entry = {
        "uri": skill_uri(skill_path, "SKILL.md"),
        "frontmatter": frontmatter,
        "resources": sorted(resources, key=lambda item: item["uri"]),
    }
    catalog.assert_valid(stable_schema("skills", "Skill"), entry)
    return entry


def decode_contents(contents: JsonObject) -> bytes:
    if "text" in contents and "blob" not in contents:
        return contents["text"].encode("utf-8")
    if "blob" in contents and "text" not in contents:
        return base64.b64decode(contents["blob"], validate=True)
    raise CheckFailure("expected exactly one resource content representation")


def valid_skill_entry(entry: JsonObject, catalog: SchemaCatalog) -> bool:
    if not catalog.valid(stable_schema("skills", "Skill"), entry):
        return False
    root, _, filename = entry["uri"].rpartition("/")
    if (
        filename != "SKILL.md"
        or root.rsplit("/", 1)[-1] != entry["frontmatter"]["name"]
    ):
        return False
    resources = entry["resources"]
    if resources == "dynamic":
        return True
    uris = [item["uri"] for item in resources]
    return (
        len(uris) == len(set(uris))
        and entry["uri"] in uris
        and sum(item["size"] for item in resources) <= MAX_SKILL_BYTES
        and all(
            uri.startswith(root + "/") and safe_relative(unquote(uri[len(root) + 1 :]))
            for uri in uris
        )
    )


def skills_frontmatter(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    try:
        return success(
            frontmatter=parse_frontmatter(
                data["text"].encode(), data["directory"], catalog
            )
        )
    except (CheckFailure, UnicodeError):
        return refusal("invalid_frontmatter")


def skills_manifest(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    try:
        files = {
            name: decode_contents(contents) for name, contents in data["files"].items()
        }
        return success(skill=skill_entry(data["skillPath"], files, catalog))
    except (CheckFailure, UnicodeError, binascii.Error):
        return refusal("invalid_skill")


def skills_verify(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    entry = data["skill"]
    if not valid_skill_entry(entry, catalog):
        return refusal("invalid_manifest")
    if entry["resources"] == "dynamic":
        return refusal("not_content_bound")
    expected = next(
        (item for item in entry["resources"] if item["uri"] == data["uri"]), None
    )
    if expected is None:
        return refusal("unlisted_file")
    try:
        raw = decode_contents(data["contents"])
        if len(raw) != expected["size"] or sha256(raw) != expected["digest"]:
            return refusal("digest_mismatch")
        if data["uri"] == entry["uri"]:
            actual = parse_frontmatter(raw, entry["frontmatter"]["name"], catalog)
            if frontmatter_bytes(actual) != frontmatter_bytes(entry["frontmatter"]):
                return refusal("frontmatter_mismatch")
    except (CheckFailure, UnicodeError, binascii.Error):
        return refusal("invalid_contents")
    return success()


def skills_approval(data: JsonObject, catalog: SchemaCatalog) -> bool:
    def binding(entry: JsonObject):
        if not valid_skill_entry(entry, catalog) or entry["resources"] == "dynamic":
            return None
        return canonical_bytes(
            {
                "uri": entry["uri"],
                "frontmatter": entry["frontmatter"],
                "resources": sorted(entry["resources"], key=lambda item: item["uri"]),
            }
        )

    old = binding(data["approved"])
    return (
        old is not None
        and old == binding(data["current"])
        and data["approvedOrigin"] == data["currentOrigin"]
    )


def skills_catalog(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    entries = data["entries"]
    require(
        all(valid_skill_entry(item["skill"], catalog) for item in entries),
        "invalid catalog entry",
    )
    visible = [
        item["skill"]
        for item in entries
        if "principals" not in item or data["principal"] in item["principals"]
    ]
    scope = "private" if data["tenantFiltered"] else "public"
    # A private response must be used whenever access filters affect the catalog.
    if any("principals" in item for item in entries):
        scope = "private"
    result = {"resultType": "complete", "ttlMs": data["ttlMs"], "cacheScope": scope}
    if data["method"] == "skills/list":
        return {**result, "skills": sorted(visible, key=lambda skill: skill["uri"])}
    if data["method"] == "skills/get":
        skill = next((skill for skill in visible if skill["uri"] == data["uri"]), None)
        return {**result, "skill": skill} if skill else refusal("not_found")
    require(False, "unknown skills catalog method")
    return {}


def skills_directory(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    if not data["directoryRead"]:
        return refusal("unsupported")
    if data["mimeType"] != "inode/directory":
        return refusal("not_directory")
    root = data["uri"].rstrip("/") + "/"
    children = [
        resource
        for resource in data["resources"]
        if resource["uri"].startswith(root) and "/" not in resource["uri"][len(root) :]
    ]
    return {
        "resultType": "complete",
        "ttlMs": data["ttlMs"],
        "cacheScope": data["cacheScope"],
        "resources": sorted(children, key=lambda resource: resource["uri"]),
    }


# Resources: plain-data routing, byte budgets, cache and stream policies.
def resources_resolve(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    for resource in data["static"]:
        if resource["uri"] == data["uri"]:
            return success(route="static", contents=resource["contents"])
    for template in data["templates"]:
        expanded = uritemplate.expand(template["uriTemplate"], template["variables"])
        if expanded == data["uri"]:
            return success(route="template", contents=template["contents"])
    return refusal("not_found")


def resources_guard(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    uri, root = urlsplit(data["uri"]), urlsplit(data["root"])
    if uri.scheme != root.scheme or uri.netloc != root.netloc:
        return refusal("scheme_or_authority")
    decoded = unquote(uri.path)
    prefix = unquote(root.path).rstrip("/") + "/"
    if not decoded.startswith(prefix) or not safe_relative(decoded[len(prefix) :]):
        return refusal("outside_root")
    if len(decode_contents(data["contents"])) > data["maxBytes"]:
        return refusal("size_limit")
    return success()


def resources_overflow(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    raw = canonical_bytes(data["result"])
    if len(raw) <= data["thresholdBytes"]:
        return {"result": data["result"], "stored": None}
    link = {
        "type": "resource_link",
        "name": "Full result",
        "uri": data["uri"],
        "mimeType": "application/json",
        "size": len(raw),
    }
    result = {
        "resultType": "complete",
        "content": [link],
        "structuredContent": {"overflow": True, "sizeBytes": len(raw)},
    }
    if "isError" in data["result"]:
        result["isError"] = data["result"]["isError"]
    stored = {
        "resultType": "complete",
        "ttlMs": data["ttlMs"],
        "cacheScope": data["cacheScope"],
        "contents": [
            {"uri": data["uri"], "mimeType": "application/json", "text": raw.decode()}
        ],
    }
    return {"result": result, "stored": stored}


def resources_cache(data: JsonObject, _catalog: SchemaCatalog) -> bool:
    age = data["nowMs"] - data["receivedAtMs"]
    return 0 <= age < data["ttlMs"] and (
        data["cacheScope"] == "public" or data["cachedFor"] == data["principal"]
    )


LIST_FILTERS = {
    "toolsListChanged": "notifications/tools/list_changed",
    "promptsListChanged": "notifications/prompts/list_changed",
    "resourcesListChanged": "notifications/resources/list_changed",
}


def resources_subscription(
    data: JsonObject, _catalog: SchemaCatalog
) -> list[JsonObject]:
    requested, supported = data["requested"], data["supported"]
    accepted = {
        key: True for key in LIST_FILTERS if requested.get(key) and supported.get(key)
    }
    uris = [
        uri
        for uri in requested.get("resourceSubscriptions", [])
        if uri in supported.get("resourceSubscriptions", [])
    ]
    if uris:
        accepted["resourceSubscriptions"] = uris
    meta = {NS + "subscriptionId": data["id"]}

    def notify(method: str, **params: Any) -> JsonObject:
        return {"jsonrpc": "2.0", "method": method, "params": {"_meta": meta, **params}}

    result = [
        notify("notifications/subscriptions/acknowledged", notifications=accepted)
    ]
    types = {method for key, method in LIST_FILTERS.items() if accepted.get(key)}
    for event in data["events"]:
        method = event["method"]
        if method in types:
            result.append(notify(method))
        elif method == "notifications/resources/updated" and event["uri"] in uris:
            result.append(notify(method, uri=event["uri"]))
    return result


# Discovery and deterministic tool catalog policy.
def discovery_tools(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    tools = sorted(data["tools"], key=lambda tool: tool["name"])
    if len({tool["name"] for tool in tools}) != len(tools):
        return refusal("duplicate_name")
    budget = 0
    for tool in tools:
        if not catalog.valid(stable_schema("core", "Tool"), tool):
            return refusal("invalid_schema")
        for key in ("inputSchema", "outputSchema"):
            if key in tool:
                if not embedded_schema_valid(tool[key]):
                    return refusal("invalid_schema")
                budget += len(canonical_bytes(tool[key]))
    if budget > data["schemaBudgetBytes"]:
        return refusal("schema_budget")
    return success(tools=tools, schemaBytes=budget)


def routing_headers(request: JsonObject) -> JsonObject:
    method = request["method"]
    params = request["params"]
    headers = {
        "Mcp-Method": method,
        "Mcp-Protocol-Version": params["_meta"][NS + "protocolVersion"],
    }
    fields = {
        "tools/call": "name",
        "prompts/get": "name",
        "resources/read": "uri",
        "skills/get": "uri",
        "resources/directory/read": "uri",
        "tasks/get": "taskId",
        "tasks/update": "taskId",
        "tasks/cancel": "taskId",
    }
    if method in fields:
        headers["Mcp-Name"] = params[fields[method]]
    return headers


def discovery_headers(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    headers = routing_headers(data["request"])
    if "received" in data:
        received = {key.lower(): value for key, value in data["received"].items()}
        if any(received.get(key.lower()) != value for key, value in headers.items()):
            return refusal("header_mismatch")
        if "Mcp-Name" not in headers and "mcp-name" in received:
            return refusal("header_mismatch")
    return success(headers=headers)


# MRTR and tasks: decoded claims/abstract lifecycle only, no token codec.
def mrtr_continuation(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    claims = data["claims"]
    if not data["authenticated"] or not catalog.valid(
        stable_schema("mrtr", "ContinuationClaims"), claims
    ):
        return refusal("invalid_continuation")
    if not claims["issuedAtMs"] <= data["nowMs"] < claims["expiresAtMs"]:
        return refusal("expired_or_not_yet_valid")
    if any(claims[key] != data[key] for key in ("principal", "method", "name")):
        return refusal("binding_mismatch")
    return success()


TERMINAL = {"completed", "cancelled", "failed"}


def tasks_create(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    catalog.assert_valid(stable_schema("core", "CallToolRequest"), data["request"])
    capabilities = data["request"]["params"]["_meta"][NS + "clientCapabilities"]
    if NS + "tasks" not in capabilities.get("extensions", {}):
        return refusal("missing_client_capability")
    if not data["durable"]:
        return refusal("task_not_durable")
    task = {"resultType": "task", **data["task"]}
    catalog.assert_valid(stable_schema("tasks", "CreateTaskResult"), task)
    return task


def tasks_transition(data: JsonObject, _catalog: SchemaCatalog) -> list[JsonObject]:
    status = data["status"]
    cancelled = data.get("cancelRequested", False)
    results = []
    for action in data["actions"]:
        event = action["event"]
        accepted = True
        if event == "tasks/get":
            pass
        elif status in TERMINAL:
            accepted = False
        elif event == "tasks/cancel":
            cancelled = True
        elif event == "cancel_ack" and cancelled:
            status = "cancelled"
        elif event == "request_input" and status == "working" and not cancelled:
            status = "input_required"
        elif event == "tasks/update" and status == "input_required" and not cancelled:
            if set(action["inputResponses"]) == set(action["pending"]):
                status = "working"
            else:
                accepted = False
        elif event == "complete" and status == "working":
            status = "completed"
        elif event == "fail":
            status = "failed"
        else:
            accepted = False
        results.append(
            {"accepted": accepted, "status": status, "cancelRequested": cancelled}
        )
    return results


# Observability and UI.
def observability_trace(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    trace = {
        key: data["_meta"][key]
        for key in ("traceparent", "tracestate", "baggage")
        if key in data["_meta"]
    }
    if not catalog.valid(stable_schema("observability", "TraceContext"), trace):
        return refusal("invalid_trace_context")
    return success(_meta=trace)


def observability_redact(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    schema = catalog.resolve(
        SCHEMA_BASE + stable_schema("observability", "TelemetryAttributes"), stable=True
    )
    result = {}
    for key, rule in schema["properties"].items():
        if key in data:
            if data[key] in rule["enum"]:
                result[key] = data[key]
            elif "other" in rule["enum"]:
                result[key] = "other"
    catalog.assert_valid(stable_schema("observability", "TelemetryAttributes"), result)
    return result


def ui_bundle(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    bundle = data["bundle"]
    if not catalog.valid(stable_schema("ui", "UiBundle"), bundle):
        return refusal("invalid_ui")
    if bundle["tool"]["_meta"]["ui"]["resourceUri"] != bundle["resource"]["uri"]:
        return refusal("uri_mismatch")
    summary = bundle["result"]["structuredContent"]
    if len(canonical_bytes(summary)) > data["summaryBudgetBytes"]:
        return refusal("summary_budget")
    html = bundle["resource"]["text"]
    if html and any(
        isinstance(node, str) and html in node for node in walk_json(bundle["result"])
    ):
        return refusal("inline_html")
    return success()


# Security: inputs represent synthetic outcomes of trusted verification hooks.
def security_authorize(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    if not data["verified"] or data["resource"] not in data["audiences"]:
        return {"status": 401, "error": "invalid_token"}
    required = sorted(set(data["requiredScopes"]))
    if not set(required) <= set(data["scopes"]):
        return {
            "status": 403,
            "error": "insufficient_scope",
            "wwwAuthenticate": 'Bearer error="insufficient_scope", scope="'
            + " ".join(required)
            + '", resource_metadata="'
            + data["resourceMetadata"]
            + '"',
        }
    return {"status": 200}


def security_issuer(data: JsonObject, _catalog: SchemaCatalog) -> bool:
    return data["iss"] == data["expectedIssuer"]


def cimd_check(
    data: JsonObject, catalog: SchemaCatalog, *, experimental: bool
) -> JsonObject:
    version = data["draft"]
    if version != ("03" if experimental else "00"):
        return refusal("unsupported_draft")
    schema = (
        preview_schema("core", "CimdDraft03")
        if experimental
        else stable_schema("security", "CimdDraft00")
    )
    document = data["document"]
    if not catalog.valid(schema, document, experimental=experimental):
        return refusal("invalid_document")
    client_id = document["client_id"]
    url = urlsplit(client_id)
    if any(part in (".", "..") for part in unquote(url.path).split("/")):
        return refusal("invalid_document")
    if data["requestedId"] != client_id or data["fetchedId"] != client_id:
        return refusal("identifier_mismatch")
    if data["status"] != 200 or data["redirected"]:
        return refusal("invalid_fetch")
    return success()


def security_cimd(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    return cimd_check(data, catalog, experimental=False)


def security_lockfile(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    if not catalog.valid(stable_schema("security", "Lockfile"), data["lockfile"]):
        return refusal("invalid_lockfile")
    pins = data["lockfile"]["pins"]
    actual = {key: json_digest(value) for key, value in data["snapshots"].items()}
    changed = sorted(
        key for key in pins.keys() | actual.keys() if pins.get(key) != actual.get(key)
    )
    return (
        success()
        if not changed
        else {"ok": False, "reason": "digest_mismatch", "changed": changed}
    )


# Explicit opt-in draft policy examples. No experimental behavior is used by
# a stable vector, apart from checking rejection of unsupported inputs.
def preview_gate(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    if not data["enabled"]:
        return {"protocolVersion": STABLE, "extensions": []}
    extensions = sorted(
        DRAFT_EXTENSIONS & set(data["requested"]) & set(data["peerExtensions"])
    )
    return {"protocolVersion": PREVIEW, "extensions": extensions}


def preview_cimd(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    return cimd_check(data, catalog, experimental=True)


def preview_files(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    required = []
    ids = set()
    for file in data["files"]:
        if not catalog.valid(
            preview_schema("files", "FileInput"), file, experimental=True
        ):
            return refusal("invalid_file")
        if file["id"] in ids:
            return refusal("duplicate_file_id")
        ids.add(file["id"])
        if file["size"] > data["maxSize"]:
            return refusal("size_limit")
        if "data" in file:
            if len(base64.b64decode(file["data"], validate=True)) != file["size"]:
                return refusal("size_mismatch")
        elif file["size"] > 0:
            if not data["uploadSupported"]:
                return refusal("unsupported")
            required.append(file["id"])
    return success(uploadIds=required)


def preview_interceptors(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    event, phase = data["event"], data["phase"]
    interceptors = [
        item
        for item in data["interceptors"]
        if any(
            hook["phase"] == phase
            and (event in hook["events"] or "*" in hook["events"])
            for hook in item["hooks"]
        )
    ]

    def priority(item: JsonObject) -> tuple[int, str]:
        hint = item.get("priorityHint", 0)
        return (hint.get(phase, 0) if isinstance(hint, dict) else hint, item["name"])

    return {
        "validators": sorted(
            item["name"] for item in interceptors if item["type"] == "validation"
        ),
        "mutators": [
            item["name"]
            for item in sorted(interceptors, key=priority)
            if item["type"] == "mutation"
        ],
    }


def preview_events(data: JsonObject, catalog: SchemaCatalog) -> JsonObject:
    seen = set(data["seen"])
    events = []
    schema = data["payloadSchema"]
    require(embedded_schema_valid(schema), "invalid event payload schema")
    validator = Draft202012Validator(
        schema, registry=Registry(), format_checker=FORMATS
    )
    for event in data["events"]:
        if event["name"] != data["name"] or not validator.is_valid(event["data"]):
            continue
        if event["eventId"] not in seen:
            events.append(event)
            seen.add(event["eventId"])
    return {"events": events, "seen": sorted(seen)}


def preview_variants(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    available = data["availableVariants"]
    if not available or len(set(available)) != len(available):
        return refusal("invalid_variants")
    selected = data.get("selected", available[0])
    if selected not in available:
        return refusal("unknown_variant")
    return success(variant=selected, tools=data["catalogs"][selected])


def preview_filesystems(data: JsonObject, _catalog: SchemaCatalog) -> JsonObject:
    if data["method"] not in ("resources/write", "resources/delete"):
        return refusal("unsupported")
    has_match, has_none = "ifMatch" in data, "ifNoneMatch" in data
    if has_match == has_none or (
        has_none
        and (data["ifNoneMatch"] != "*" or data["method"] == "resources/delete")
    ):
        return refusal("invalid_precondition")
    current = data["currentRevision"]
    if has_none:
        return success() if current is None else refusal("already_exists")
    if current is None:
        return refusal("not_found")
    return success() if current == data["ifMatch"] else refusal("revision_mismatch")


OPERATIONS = {
    "skills.frontmatter": skills_frontmatter,
    "skills.manifest": skills_manifest,
    "skills.verify": skills_verify,
    "skills.approval": skills_approval,
    "skills.catalog": skills_catalog,
    "skills.directory": skills_directory,
    "resources.resolve": resources_resolve,
    "resources.guard": resources_guard,
    "resources.overflow": resources_overflow,
    "resources.cache": resources_cache,
    "resources.subscription": resources_subscription,
    "discovery.tools": discovery_tools,
    "discovery.headers": discovery_headers,
    "mrtr.continuation": mrtr_continuation,
    "tasks.create": tasks_create,
    "tasks.transition": tasks_transition,
    "observability.trace": observability_trace,
    "observability.redact": observability_redact,
    "ui.bundle": ui_bundle,
    "security.authorize": security_authorize,
    "security.issuer": security_issuer,
    "security.cimd": security_cimd,
    "security.lockfile": security_lockfile,
    EXPERIMENTAL_SUITE + ".gate": preview_gate,
    EXPERIMENTAL_SUITE + ".cimd": preview_cimd,
    EXPERIMENTAL_SUITE + ".files": preview_files,
    EXPERIMENTAL_SUITE + ".interceptors": preview_interceptors,
    EXPERIMENTAL_SUITE + ".events": preview_events,
    EXPERIMENTAL_SUITE + ".variants": preview_variants,
    EXPERIMENTAL_SUITE + ".filesystems": preview_filesystems,
}


def check_codeact(case: JsonObject, vectors: list[JsonObject]) -> None:
    """Check references and error shapes; TypeScript and Rust check the outcomes."""
    operation = case["operation"].removeprefix(CODEACT + ".")
    require(operation in CODEACT_OPERATIONS, "unknown CodeAct operation")
    registry = case["input"].get("registry")
    if isinstance(registry, str):
        require(
            any(
                other["id"] == registry
                and isinstance(other["input"].get("registry"), dict)
                for other in vectors
            ),
            "unknown registry reference",
        )
    else:
        require(
            isinstance(registry, dict) != (operation == "failure"), "missing registry"
        )
    expected = case["expected"]
    if operation == "run":
        require(
            set(expected)
            == ({"ok", "value"} if expected["ok"] else {"ok", "code", "line", "symbol"}),
            "incomplete CodeAct outcome",
        )
        return
    if operation in {"failure", "symbol"}:
        error = expected
    elif expected["ok"] or operation == "catalog":
        return
    else:
        error = expected["error"]
    missing = FAILURE_KEYS - set(error)
    require(
        set(error) <= FAILURE_KEYS
        and (
            not missing or missing == {"message"} and error["code"] in UNWORDED_CODES
        ),
        "incomplete CodeAct failure",
    )


def check_vectors(
    root: Path, catalog: SchemaCatalog
) -> tuple[JsonObject, dict[str, int]]:
    folder = root / "conformance"
    expected_files = {f"{suite}/vectors.json" for suite in SUITES}
    actual_files = {
        path.relative_to(folder).as_posix() for path in folder.rglob("*.json")
    }
    require(
        actual_files - {"digests.json"} == expected_files,
        "missing or unexpected vector documents",
    )
    digests = {}
    counts = {}
    for suite in SUITES:
        relative = f"{suite}/vectors.json"
        doc = load_json(folder / relative)
        catalog.assert_valid("conformance.schema.json#/$defs/Suite", doc)
        require(doc["suite"] == suite, "suite name does not match directory")
        experimental = doc["experimental"]
        ids = set()
        for index, case in enumerate(doc["vectors"]):
            case_id = case["id"]
            try:
                require(case_id not in ids, "duplicate vector ID")
                ids.add(case_id)
                operation = case["operation"]
                for assertion in case.get("checks", []):
                    got = catalog.valid(
                        assertion["schema"],
                        pointer(case, assertion["target"]),
                        experimental=experimental,
                    )
                    require(got == assertion["valid"], "schema assertion failed")
                if operation == "schema":
                    actual = catalog.valid(
                        case["schema"], case["input"], experimental=experimental
                    )
                else:
                    require(
                        operation.startswith(suite + "."), "operation in wrong suite"
                    )
                    if suite == CODEACT:
                        check_codeact(case, doc["vectors"])
                        actual = case["expected"]
                    else:
                        require(operation in OPERATIONS, "unknown reference operation")
                        actual = OPERATIONS[operation](case["input"], catalog)
                require(
                    canonical_bytes(actual) == canonical_bytes(case["expected"]),
                    "expected outcome mismatch",
                )
            except CheckFailure as error:
                raise CheckFailure(f"{suite}/{case_id}: {error}") from None
            except (KeyError, TypeError, ValueError, IndexError, UnicodeError):
                raise CheckFailure(
                    f"{suite}/{index + 1}: malformed vector input"
                ) from None
        counts[suite] = len(ids)
        digests[relative] = json_digest(doc)
    return {
        "version": 1,
        "algorithm": "sha256",
        "canonicalization": "blitz-conformance-json-v1",
        "files": digests,
    }, counts


def check_skills_dir(directory: Path, catalog: SchemaCatalog) -> tuple[int, int]:
    require(
        directory.is_dir() and not directory.is_symlink(),
        "skills directory is missing or linked",
    )
    skills = []
    files = []
    for root, dirs, names in os.walk(directory, followlinks=False):
        root_path = Path(root)
        for name in dirs + names:
            path = root_path / name
            require(not path.is_symlink(), "skills directory contains a symlink")
            require(
                path.is_file() or path.is_dir(),
                "skills directory contains a non-regular entry",
            )
        for name in names:
            path = root_path / name
            files.append(path)
            if name == "SKILL.md":
                skills.append(path.parent)
    require(bool(skills), "no SKILL.md files in skills directory")
    file_count = 0
    for skill in sorted(skills):
        relative = skill.relative_to(directory).as_posix()
        if relative == ".":
            relative = skill.name
        entries = {}
        total_size = 0
        for path in sorted(files):
            if not path.is_relative_to(skill):
                continue
            require(len(entries) < MAX_SKILL_FILES, "skill file count exceeds limit")
            size = path.stat().st_size
            total_size += size
            require(total_size <= MAX_SKILL_BYTES, "skill byte size exceeds limit")
            raw = path.read_bytes()
            require(len(raw) == size, "skill file changed during read")
            entries[path.relative_to(skill).as_posix()] = raw
        entry = skill_entry(relative, entries, catalog)
        require(valid_skill_entry(entry, catalog), "invalid generated skill manifest")
        # A detached SEP-2640 Skill entry can be published next to a directory.
        # A manifest inside its own directory would have a self-referential hash.
        detached = skill.with_name(skill.name + ".manifest.json")
        if detached.is_file():
            require(not detached.is_symlink(), "linked detached skill manifest")
            claimed = load_json(detached)
            require(
                valid_skill_entry(claimed, catalog), "invalid detached skill manifest"
            )
            require(
                claimed["resources"] != "dynamic", "directory skill cannot be dynamic"
            )
            claimed = {
                **claimed,
                "resources": sorted(claimed["resources"], key=lambda item: item["uri"]),
            }
            require(
                frontmatter_bytes(claimed) == frontmatter_bytes(entry),
                "detached skill manifest mismatch",
            )
        file_count += len(entries)
    return len(skills), file_count


def run(
    root: Path, *, skills_dir: Path | None = None, print_digests: bool = False
) -> None:
    scanned = scan_published(root)
    catalog = SchemaCatalog(root / "spec")
    index, counts = check_vectors(root, catalog)
    if not print_digests:
        locked = load_json(root / "conformance" / "digests.json")
        catalog.assert_valid("conformance.schema.json#/$defs/DigestIndex", locked)
        require(
            canonical_bytes(index) == canonical_bytes(locked),
            "vector digest index mismatch",
        )
    if skills_dir is not None:
        n_skills, n_files = check_skills_dir(skills_dir, catalog)
        print(
            f"skill directories: {n_skills}, manifest entries: {n_files}",
            file=sys.stderr,
        )
    if print_digests:
        print(json.dumps(index, sort_keys=True, indent=2))
    else:
        for suite, count in counts.items():
            print(f"{suite}: {count} vectors")
        print(
            f"schema documents: {len(catalog.schemas)}; vectors: {sum(counts.values())}; "
            f"hygiene files: {scanned}; deterministic digests: {len(index['files'])}"
        )
        print("ok")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--skills-dir",
        type=Path,
        help="also validate skill directories and file manifests",
    )
    parser.add_argument(
        "--print-digests",
        action="store_true",
        help="validate fixtures and print a reviewed digest index",
    )
    args = parser.parse_args()
    try:
        run(ROOT, skills_dir=args.skills_dir, print_digests=args.print_digests)
    except CheckFailure as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        IndexError,
        RecursionError,
        SchemaError,
    ):
        # Exception payloads can include untrusted file contents, hostnames or paths.
        print("FAIL: missing or malformed artifact (details redacted)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
