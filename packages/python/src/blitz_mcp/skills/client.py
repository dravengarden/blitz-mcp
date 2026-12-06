"""Lazy verified skill loading and origin/authorization-bound approvals."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

from mcp.shared.exceptions import MCPError

from blitz_mcp.protocol import (
    JsonObject,
    PolicyError,
    ResourceUri,
    Rpc,
    Sha256Digest,
    SkillUri,
    object_value,
    objects,
)
from blitz_mcp.resources import content_bytes

from .manifest import MAX_SKILL_BYTES, Skill, approval_digest, verify_file


@dataclass(frozen=True, slots=True)
class Approval:
    origin: str
    principal: str
    uri: SkillUri
    digest: Sha256Digest


type Invalidated = Callable[[Approval], None]


class ApprovalStore:
    """Application approval records, never an instruction to execute a skill."""

    def __init__(self, on_invalidated: Invalidated | None = None) -> None:
        self._records: dict[tuple[str, str, SkillUri], Approval] = {}
        self._on_invalidated = on_invalidated

    def approve(self, origin: str, principal: str, skill: Skill) -> Approval:
        record = Approval(origin, principal, skill.uri, approval_digest(skill))
        self._records[(origin, principal, skill.uri)] = record
        return record

    def invalidate(self, origin: str, principal: str, uri: SkillUri) -> None:
        if (
            old := self._records.pop((origin, principal, uri), None)
        ) is not None and self._on_invalidated is not None:
            self._on_invalidated(old)

    def reconcile(self, origin: str, principal: str, skills: list[Skill]) -> None:
        observed = {skill.uri for skill in skills}
        for key in list(self._records):
            if key[:2] == (origin, principal) and key[2] not in observed:
                self.invalidate(origin, principal, key[2])
        for skill in skills:
            self.matches(origin, principal, skill)

    def matches(self, origin: str, principal: str, skill: Skill) -> bool:
        record = self._records.get((origin, principal, skill.uri))
        if record is None:
            return False
        try:
            if record.digest == approval_digest(skill):
                return True
        except PolicyError:
            pass
        self.invalidate(origin, principal, skill.uri)
        return False


class SkillClient:
    def __init__(
        self,
        rpc: Rpc,
        *,
        origin: str,
        principal: str,
        approvals: ApprovalStore | None = None,
    ) -> None:
        self._rpc = rpc
        self.origin = origin
        self.principal = principal
        self.approvals = approvals or ApprovalStore()

    async def list(self) -> list[Skill]:
        skills: list[Skill] = []
        seen_cursors: set[str] = set()
        params: JsonObject = {}
        for _ in range(100):
            result = await self._rpc.rpc("skills/list", params)
            if result.get("resultType") != "complete":
                raise PolicyError("invalid_manifest")
            skills.extend(Skill.model_validate(entry) for entry in objects(result.get("skills")))
            cursor = result.get("nextCursor")
            if cursor is None:
                break
            if not isinstance(cursor, str) or not cursor or cursor in seen_cursors:
                raise PolicyError("invalid_cursor")
            seen_cursors.add(cursor)
            params = {"cursor": cursor}
        else:
            raise PolicyError("page_limit")
        if len({skill.uri for skill in skills}) != len(skills):
            raise PolicyError("duplicate_uri")
        self.approvals.reconcile(self.origin, self.principal, skills)
        return skills

    async def get(self, uri: SkillUri) -> Skill:
        try:
            result = await self._rpc.rpc("skills/get", {"uri": uri})
            if result.get("resultType") != "complete":
                raise PolicyError("invalid_manifest")
            skill = Skill.model_validate(result.get("skill"))
            if skill.uri != uri:
                raise PolicyError("uri_mismatch")
            self.approvals.matches(self.origin, self.principal, skill)
            return skill
        except (ValueError, MCPError):
            self.approvals.invalidate(self.origin, self.principal, uri)
            raise

    async def read_verified(self, skill: Skill, uri: ResourceUri) -> bytes:
        """Fetch lazily, requiring exact URI, size, digest and entrypoint frontmatter."""
        try:
            skill = Skill.model_validate(
                object_value(skill.model_dump(mode="json", by_alias=True, exclude_none=True))
            )
            if skill.resources == "dynamic":
                raise PolicyError("not_content_bound")
            if not any(item.uri == uri for item in skill.resources):
                raise PolicyError("unlisted_file")
            result = await self._rpc.rpc("resources/read", {"uri": uri})
            contents = objects(result.get("contents"))
            if (
                result.get("resultType") != "complete"
                or len(contents) != 1
                or contents[0].get("uri") != uri
            ):
                raise PolicyError("uri_mismatch")
            raw = content_bytes(contents[0], max_bytes=MAX_SKILL_BYTES)
            return verify_file(skill, uri, raw)
        except (ValueError, MCPError):
            self.approvals.invalidate(self.origin, self.principal, skill.uri)
            raise
