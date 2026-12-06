"""Asynchronous memory, directory and dynamic Skills providers."""

from __future__ import annotations

import mimetypes
import os
import stat
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

import anyio

from blitz_mcp.protocol import PolicyError, RequestContext, ResourceUri, safe_relative

from .manifest import MAX_SKILL_BYTES, MAX_SKILL_FILES, Skill, build_manifest, skill_resource_uri

type SkillReader = Callable[[RequestContext, ResourceUri], Awaitable[bytes]]


@dataclass(frozen=True, slots=True)
class SkillEntry:
    skill: Skill
    reader: SkillReader
    principals: frozenset[str] | None = None

    def allows(self, principal: str) -> bool:
        return self.principals is None or principal in self.principals


class SkillProvider(Protocol):
    """A provider can regenerate its catalog for each request.

    Set tenant_filtered if its entry list or contents depend on request identity.
    """

    @property
    def tenant_filtered(self) -> bool: ...

    async def entries(self, ctx: RequestContext, /) -> Sequence[SkillEntry]: ...


def guess_mime(uri: str) -> str:
    return mimetypes.guess_type(uri)[0] or "application/octet-stream"


class MemorySkillProvider:
    """An immutable byte snapshot of one collection, including nested skills."""

    def __init__(
        self,
        files: Mapping[str, bytes],
        *,
        principals: frozenset[str] | None = None,
    ) -> None:
        frozen = dict(files)
        for path in frozen:
            if not safe_relative(path):
                raise PolicyError("invalid_skill")
        paths = sorted(
            path.removesuffix("/SKILL.md") for path in frozen if path.endswith("/SKILL.md")
        )
        if "SKILL.md" in frozen or not paths:
            raise PolicyError("invalid_skill")
        entries: list[SkillEntry] = []
        for skill_path in paths:
            prefix = skill_path + "/"
            bundle = {
                path[len(prefix) :]: raw for path, raw in frozen.items() if path.startswith(prefix)
            }
            skill = build_manifest(skill_path, bundle)
            by_uri = {skill_resource_uri(skill_path, path): raw for path, raw in bundle.items()}
            entries.append(SkillEntry(skill, self._reader(by_uri), principals))
        self._entries = tuple(entries)
        self._tenant_filtered = principals is not None

    @classmethod
    def from_files(
        cls,
        skill_path: str,
        files: Mapping[str, bytes],
        *,
        principals: frozenset[str] | None = None,
    ) -> MemorySkillProvider:
        return cls(
            {skill_path + "/" + path: raw for path, raw in files.items()}, principals=principals
        )

    @staticmethod
    def _reader(files: Mapping[ResourceUri, bytes]) -> SkillReader:
        async def read(_ctx: RequestContext, uri: ResourceUri) -> bytes:
            try:
                return files[uri]
            except KeyError as exc:
                raise PolicyError("not_found") from exc

        return read

    @property
    def tenant_filtered(self) -> bool:
        return self._tenant_filtered

    async def entries(self, _ctx: RequestContext) -> Sequence[SkillEntry]:
        return [
            SkillEntry(entry.skill.model_copy(deep=True), entry.reader, entry.principals)
            for entry in self._entries
        ]


class EntryProvider:
    """Compose already described entries, e.g. a remote or embedded provider."""

    def __init__(
        self,
        entries: Sequence[SkillEntry],
        *,
        tenant_filtered: bool = False,
    ) -> None:
        self._entries = tuple(
            SkillEntry(
                entry.skill.model_copy(deep=True),
                entry.reader,
                entry.principals,
            )
            for entry in entries
        )
        self._filtered = tenant_filtered or any(entry.principals is not None for entry in entries)

    @property
    def tenant_filtered(self) -> bool:
        return self._filtered

    async def entries(self, _ctx: RequestContext) -> Sequence[SkillEntry]:
        return [
            SkillEntry(entry.skill.model_copy(deep=True), entry.reader, entry.principals)
            for entry in self._entries
        ]


type SkillGenerator = Callable[[RequestContext], Awaitable[Sequence[SkillEntry]]]


class DynamicSkillProvider:
    """A request-scoped generator. Content-dependent catalogs default to private."""

    def __init__(self, generate: SkillGenerator, *, tenant_filtered: bool = True) -> None:
        self._generate = generate
        self._tenant_filtered = tenant_filtered

    @property
    def tenant_filtered(self) -> bool:
        return self._tenant_filtered

    async def entries(self, ctx: RequestContext) -> Sequence[SkillEntry]:
        return await self._generate(ctx)


class DirectorySkillProvider:
    """Snapshot a directory collection off the event loop, rejecting symlinks.

    The configured root is trusted; each path below it is checked, and POSIX
    reads use no-follow directory descriptors to avoid symlink substitution.
    If root itself contains SKILL.md, its basename is part of the skill URI.
    """

    def __init__(
        self,
        root: Path,
        *,
        namespace: str | None = None,
        principals: frozenset[str] | None = None,
    ) -> None:
        if namespace is not None and not safe_relative(namespace):
            raise PolicyError("invalid_skill")
        self._root = root.absolute()
        self._namespace = namespace
        self._principals = principals

    @property
    def tenant_filtered(self) -> bool:
        return self._principals is not None

    def _read_file(self, rel: Path) -> bytes:
        # The POSIX branch opens each ancestor relative to an already-open,
        # no-follow descriptor. On other systems reject symlinks before reads.
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        if os.open in os.supports_dir_fd and hasattr(os, "O_DIRECTORY"):
            dir_flags = flags | os.O_DIRECTORY
            fd = os.open(self._root, dir_flags)
            try:
                for part in rel.parts[:-1]:
                    child = os.open(part, dir_flags, dir_fd=fd)
                    os.close(fd)
                    fd = child
                raw_fd = os.open(rel.name, flags | getattr(os, "O_NONBLOCK", 0), dir_fd=fd)
            finally:
                os.close(fd)
        else:
            path = self._root / rel
            if path.is_symlink() or any(parent.is_symlink() for parent in path.parents):
                raise PolicyError("invalid_skill")
            raw_fd = os.open(path, flags)
        with os.fdopen(raw_fd, "rb") as reader:
            info = os.fstat(reader.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_size > MAX_SKILL_BYTES:
                raise PolicyError("invalid_skill")
            raw = reader.read(MAX_SKILL_BYTES + 1)
            if len(raw) > MAX_SKILL_BYTES:
                raise PolicyError("invalid_skill")
            return raw

    def _snapshot(self) -> MemorySkillProvider:
        try:
            if self._root.is_symlink() or not self._root.is_dir():
                raise PolicyError("invalid_skill")
            paths: list[Path] = []
            directories: list[Path] = []

            def fail(error: OSError) -> None:
                raise error

            for directory, dirs, files in self._root.walk(on_error=fail, follow_symlinks=False):
                for name in [*dirs, *files]:
                    path = directory / name
                    mode = path.lstat().st_mode
                    if not (stat.S_ISDIR(mode) if name in dirs else stat.S_ISREG(mode)):
                        raise PolicyError("invalid_skill")
                    if not safe_relative(path.relative_to(self._root).as_posix()):
                        raise PolicyError("invalid_skill")
                if "SKILL.md" in files:
                    directories.append(directory.relative_to(self._root))
                paths.extend((directory / name).relative_to(self._root) for name in files)
            if not directories:
                raise PolicyError("invalid_skill")
            root_skill = Path(".") in directories
            prefix = "/".join(
                part
                for part in (
                    self._namespace,
                    self._root.name if root_skill else None,
                )
                if part
            )
            selected: dict[str, bytes] = {}
            for directory in directories:
                bundle = [path for path in paths if path.is_relative_to(directory)]
                if len(bundle) > MAX_SKILL_FILES:
                    raise PolicyError("invalid_skill")
                total = 0
                for path in bundle:
                    key = "/".join(part for part in (prefix, path.as_posix()) if part)
                    if key not in selected:
                        selected[key] = self._read_file(path)
                    total += len(selected[key])
                    if total > MAX_SKILL_BYTES:
                        raise PolicyError("invalid_skill")
            return MemorySkillProvider(selected, principals=self._principals)
        except (OSError, UnicodeError) as exc:
            raise PolicyError("invalid_skill") from exc

    async def entries(self, ctx: RequestContext) -> Sequence[SkillEntry]:
        provider = await anyio.to_thread.run_sync(self._snapshot)
        return await provider.entries(ctx)
