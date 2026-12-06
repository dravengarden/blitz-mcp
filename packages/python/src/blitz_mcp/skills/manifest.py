"""SEP-2640 frontmatter, bounded raw-byte manifests, and integrity checks."""

from __future__ import annotations

from collections.abc import Mapping
from typing import Annotated, Literal, Self, cast
from urllib.parse import quote, unquote

import yaml
from pydantic import Field, StringConstraints, model_validator
from yaml.nodes import MappingNode, Node, ScalarNode, SequenceNode
from yaml.tokens import AliasToken, AnchorToken, TagToken

from blitz_mcp.protocol import (
    JsonObject,
    JsonValue,
    OpenModel,
    PolicyError,
    ResourceUri,
    Sha256Digest,
    SkillUri,
    StrictModel,
    compact_json,
    json_value,
    object_value,
    safe_relative,
    sha256,
    wire,
)

MAX_SKILL_FILES = 512
MAX_SKILL_BYTES = 16 << 20


class Frontmatter(OpenModel):
    name: Annotated[
        str, StringConstraints(min_length=1, max_length=64, pattern=r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
    ]
    description: Annotated[str, StringConstraints(min_length=1, max_length=1024)]
    license: str | None = None
    compatibility: Annotated[str, StringConstraints(max_length=500)] | None = None
    metadata: dict[str, str] | None = None
    allowed_tools: str | None = Field(default=None, alias="allowed-tools")


def _yaml_value(node: Node, loader: yaml.SafeLoader, depth: int = 0) -> JsonValue:
    if depth > 64:
        raise ValueError("Frontmatter nesting limit")
    tag = node.tag.removeprefix("tag:yaml.org,2002:")
    if isinstance(node, MappingNode) and tag == "map":
        data: JsonObject = {}
        for key_node, child in cast("list[tuple[Node, Node]]", node.value):
            key = _yaml_value(key_node, loader, depth + 1)
            if not isinstance(key, str) or key in data:
                raise ValueError("Duplicate or non-string YAML key")
            data[key] = _yaml_value(child, loader, depth + 1)
        return data
    if isinstance(node, SequenceNode) and tag == "seq":
        return [_yaml_value(child, loader, depth + 1) for child in cast("list[Node]", node.value)]
    if isinstance(node, ScalarNode):
        text = cast("str", node.value)
        if tag in ("str", "timestamp"):
            return text
        if tag == "bool":
            # YAML 1.2 booleans, rather than YAML 1.1's yes/no/on/off.
            return text.lower() == "true" if text.lower() in ("true", "false") else text
        if tag == "int":
            return loader.construct_yaml_int(node)
        if tag == "float":
            return json_value(loader.construct_yaml_float(node))
        if tag == "null":
            return None
    raise ValueError("Non-JSON YAML value")


def parse_frontmatter(raw: bytes, directory: str) -> Frontmatter:
    """Parse the exact UTF-8 entrypoint, rejecting aliases, tags and duplicate keys."""
    try:
        if len(raw) > MAX_SKILL_BYTES:
            raise ValueError("Skill size limit")
        lines = raw.decode("utf-8").splitlines()
        if not lines or lines[0] != "---":
            raise ValueError("Missing frontmatter")
        end = lines.index("---", 1)
        header = "\n".join(lines[1:end])
        if any(isinstance(tok, AliasToken | AnchorToken | TagToken) for tok in yaml.scan(header)):
            raise ValueError("YAML aliases and explicit tags are not supported")
        node = yaml.compose(header, Loader=yaml.SafeLoader)
        if node is None:
            raise ValueError("Missing frontmatter")
        loader = yaml.SafeLoader("")
        try:
            value = object_value(_yaml_value(node, loader))
        finally:
            loader.dispose()
        # Null is not the same as omission for optional, typed frontmatter fields.
        if any(
            value.get(key, "") is None
            for key in (
                "license",
                "compatibility",
                "metadata",
                "allowed-tools",
            )
        ):
            raise ValueError("Null frontmatter field")
        frontmatter = Frontmatter.model_validate(value)
        if frontmatter.name != directory:
            raise ValueError("Skill name does not match its directory")
    except (ValueError, TypeError, yaml.YAMLError, RecursionError) as exc:
        raise PolicyError("invalid_frontmatter") from exc
    return frontmatter


def skill_resource_uri(skill_path: str, file_path: str) -> ResourceUri:
    if not safe_relative(skill_path) or not safe_relative(file_path):
        raise PolicyError("invalid_skill")
    return ResourceUri("skill://" + quote(skill_path + "/" + file_path, safe="/-._~"))


class SkillResource(StrictModel):
    uri: ResourceUri
    digest: Sha256Digest
    size: int = Field(ge=0, le=MAX_SKILL_BYTES)


class Skill(OpenModel):
    uri: SkillUri
    frontmatter: Frontmatter
    resources: list[SkillResource] | Literal["dynamic"]
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @property
    def root(self) -> str:
        return self.uri.rsplit("/", 1)[0]

    @model_validator(mode="after")
    def _validate_manifest(self) -> Self:
        if unquote(self.root.rsplit("/", 1)[-1], errors="strict") != self.frontmatter.name:
            raise ValueError("Entrypoint name mismatch")
        if self.resources == "dynamic":
            return self
        uris = {resource.uri for resource in self.resources}
        if (
            not 1 <= len(self.resources) <= MAX_SKILL_FILES
            or len(uris) != len(self.resources)
            or self.uri not in uris
            or sum(resource.size for resource in self.resources) > MAX_SKILL_BYTES
        ):
            raise ValueError("Invalid skill manifest")
        prefix = self.root + "/"
        for uri in uris:
            if (
                not uri.startswith(prefix)
                or "?" in uri
                or "#" in uri
                or not safe_relative(unquote(uri[len(prefix) :], errors="strict"))
            ):
                raise ValueError("Resource outside skill")
        return self


def build_manifest(skill_path: str, files: Mapping[str, bytes]) -> Skill:
    """Build an entire, URI-sorted manifest; hashes cover exact raw bytes."""
    try:
        if (
            not safe_relative(skill_path)
            or "SKILL.md" not in files
            or len(files) > MAX_SKILL_FILES
            or sum(map(len, files.values())) > MAX_SKILL_BYTES
        ):
            raise ValueError("Invalid skill files")
        frontmatter = parse_frontmatter(files["SKILL.md"], skill_path.rsplit("/", 1)[-1])
        resources = sorted(
            [
                SkillResource(
                    uri=skill_resource_uri(skill_path, path),
                    digest=Sha256Digest(sha256(raw)),
                    size=len(raw),
                )
                for path, raw in files.items()
            ],
            key=lambda resource: resource.uri,
        )
        return Skill(
            uri=SkillUri(skill_resource_uri(skill_path, "SKILL.md")),
            frontmatter=frontmatter,
            resources=resources,
        )
    except ValueError as exc:
        raise PolicyError("invalid_skill") from exc


def verify_file(skill: Skill, uri: ResourceUri, raw: bytes) -> bytes:
    """Refuse dynamic, unlisted, changed, or frontmatter-inconsistent content."""
    if skill.resources == "dynamic":
        raise PolicyError("not_content_bound")
    entry = next((item for item in skill.resources if item.uri == uri), None)
    if entry is None:
        raise PolicyError("unlisted_file")
    if len(raw) != entry.size or sha256(raw) != entry.digest:
        raise PolicyError("digest_mismatch")
    if uri == skill.uri:
        try:
            actual = parse_frontmatter(raw, skill.frontmatter.name)
        except PolicyError as exc:
            raise PolicyError("frontmatter_mismatch") from exc
        if wire(actual) != wire(skill.frontmatter):
            raise PolicyError("frontmatter_mismatch")
    return raw


def approval_digest(skill: Skill) -> Sha256Digest:
    """Bind approved instructions and every resource; ignore transport metadata/order."""
    if skill.resources == "dynamic":
        raise PolicyError("not_content_bound")
    data = object_value(
        {
            "uri": skill.uri,
            "frontmatter": wire(skill.frontmatter),
            "resources": [wire(item) for item in sorted(skill.resources, key=lambda r: r.uri)],
        }
    )
    return Sha256Digest(sha256(compact_json(data)))


def approval_matches(
    approved: Skill, current: Skill, approved_origin: str, current_origin: str
) -> bool:
    try:
        return approved_origin == current_origin and approval_digest(approved) == approval_digest(
            current
        )
    except PolicyError:
        return False
