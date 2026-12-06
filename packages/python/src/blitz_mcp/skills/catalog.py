"""Multi-provider Skills catalog and directory/read handlers."""

from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import dataclass

from blitz_mcp.protocol import (
    SKILLS,
    CachePolicy,
    JsonObject,
    PolicyError,
    Registrar,
    RequestContext,
    ResourceUri,
    SkillUri,
    string,
    wire,
)
from blitz_mcp.resources import ResourceContent, ResourceDescriptor

from .manifest import MAX_SKILL_BYTES, Skill, verify_file
from .providers import SkillEntry, SkillProvider, guess_mime

type SkillFilter = Callable[[RequestContext, Skill], bool]


def directory_children(
    uri: ResourceUri,
    mime_type: str,
    resources: Sequence[ResourceDescriptor],
    policy: CachePolicy,
    *,
    directory_read: bool,
) -> JsonObject:
    if not directory_read:
        raise PolicyError("unsupported")
    if mime_type != "inode/directory":
        raise PolicyError("not_directory")
    prefix = uri.rstrip("/") + "/"
    children = [
        resource
        for resource in resources
        if resource.uri.startswith(prefix) and "/" not in resource.uri[len(prefix) :]
    ]
    return policy.result(resources=[wire(item) for item in sorted(children, key=lambda r: r.uri)])


@dataclass(frozen=True, slots=True)
class _Snapshot:
    entries: tuple[SkillEntry, ...]
    policy: CachePolicy


class SkillCatalog:
    """One tenant view for list/get/read/directory read, across independent providers."""

    def __init__(
        self,
        providers: Sequence[SkillProvider],
        *,
        ttl_ms: int = 1000,
        directory_read: bool = True,
        filter_skill: SkillFilter | None = None,
    ) -> None:
        self._providers = tuple(providers)
        self._policy = CachePolicy(ttl_ms=ttl_ms, cache_scope="public")
        self.directory_read = directory_read
        self._filter = filter_skill

    async def _snapshot(self, ctx: RequestContext) -> _Snapshot:
        entries: dict[SkillUri, SkillEntry] = {}
        private = self._filter is not None
        for provider in self._providers:
            private |= provider.tenant_filtered
            for entry in await provider.entries(ctx):
                if entry.skill.uri in entries:
                    raise PolicyError("duplicate_uri")
                # Revalidate external provider values before exposing them.
                skill = Skill.model_validate(wire(entry.skill))
                entries[skill.uri] = SkillEntry(skill, entry.reader, entry.principals)
                private |= entry.principals is not None

        def allowed(entry: SkillEntry) -> bool:
            return entry.allows(ctx.principal) and (
                self._filter is None or self._filter(ctx, entry.skill)
            )

        visible: list[SkillEntry] = []
        hidden_roots: list[str] = []
        for entry in entries.values():
            if allowed(entry):
                visible.append(entry)
            else:
                hidden_roots.append(entry.skill.root)
        # A parent's manifest includes nested skills' files. Don't leak a
        # filtered child through the parent's manifest or resource handler.
        visible = [
            entry
            for entry in visible
            if not any(root.startswith(entry.skill.root + "/") for root in hidden_roots)
        ]
        return _Snapshot(
            tuple(sorted(visible, key=lambda entry: entry.skill.uri)),
            self._policy.private() if private else self._policy,
        )

    async def list(self, ctx: RequestContext) -> JsonObject:
        snapshot = await self._snapshot(ctx)
        return snapshot.policy.result(skills=[wire(entry.skill) for entry in snapshot.entries])

    async def get(self, ctx: RequestContext, uri: SkillUri) -> JsonObject:
        snapshot = await self._snapshot(ctx)
        for entry in snapshot.entries:
            if entry.skill.uri == uri:
                return snapshot.policy.result(skill=wire(entry.skill))
        raise PolicyError("not_found")

    @staticmethod
    def _entry(snapshot: _Snapshot, uri: ResourceUri) -> SkillEntry:
        candidates = [
            entry
            for entry in snapshot.entries
            if uri.startswith(entry.skill.root + "/")
            and (
                entry.skill.resources == "dynamic"
                or any(item.uri == uri for item in entry.skill.resources)
            )
        ]
        if not candidates:
            raise PolicyError("not_found")
        return max(candidates, key=lambda entry: len(entry.skill.root))

    async def can_read(self, ctx: RequestContext, uri: ResourceUri) -> bool:
        try:
            self._entry(await self._snapshot(ctx), uri)
        except PolicyError:
            return False
        return True

    async def read(self, ctx: RequestContext, uri: ResourceUri) -> JsonObject:
        if "?" in uri or "#" in uri:
            raise PolicyError("not_found")
        snapshot = await self._snapshot(ctx)
        entry = self._entry(snapshot, uri)
        # Validate relative paths even for dynamic readers.
        from blitz_mcp.resources import guard_path

        guard_path(entry.skill.root, uri)
        raw = await entry.reader(ctx, uri)
        if len(raw) > MAX_SKILL_BYTES:
            raise PolicyError("size_limit")
        if entry.skill.resources != "dynamic":
            verify_file(entry.skill, uri, raw)
        content = ResourceContent.from_bytes(uri, raw, guess_mime(uri))
        policy = snapshot.policy if entry.skill.resources != "dynamic" else CachePolicy()
        return policy.result(contents=[wire(content)])

    async def directory(self, ctx: RequestContext, uri: ResourceUri) -> JsonObject:
        if not self.directory_read:
            raise PolicyError("unsupported")
        snapshot = await self._snapshot(ctx)
        descriptors: dict[str, ResourceDescriptor] = {}
        for entry in snapshot.entries:
            root = entry.skill.root
            descriptors[root] = ResourceDescriptor(
                uri=ResourceUri(root),
                name=root.rsplit("/", 1)[-1],
                mime_type="inode/directory",
            )
            if entry.skill.resources == "dynamic":
                continue
            for item in entry.skill.resources:
                descriptors[item.uri] = ResourceDescriptor(
                    uri=item.uri,
                    name=item.uri.rsplit("/", 1)[-1],
                    mime_type=guess_mime(item.uri),
                    size=item.size,
                )
                parent = item.uri.rsplit("/", 1)[0]
                while parent != root:
                    descriptors[parent] = ResourceDescriptor(
                        uri=ResourceUri(parent),
                        name=parent.rsplit("/", 1)[-1],
                        mime_type="inode/directory",
                    )
                    parent = parent.rsplit("/", 1)[0]
        descriptor = descriptors.get(uri.rstrip("/"))
        if descriptor is None:
            raise PolicyError("not_found")
        return directory_children(
            descriptor.uri,
            descriptor.mime_type or "",
            list(descriptors.values()),
            snapshot.policy,
            directory_read=True,
        )

    def register(self, server: Registrar) -> None:
        server.advertise(SKILLS, {"directoryRead": self.directory_read})

        async def list_skills(ctx: RequestContext, _params: JsonObject) -> JsonObject:
            return await self.list(ctx)

        async def get_skill(ctx: RequestContext, params: JsonObject) -> JsonObject:
            return await self.get(ctx, SkillUri(string(params.get("uri"))))

        async def directory(ctx: RequestContext, params: JsonObject) -> JsonObject:
            return await self.directory(ctx, ResourceUri(string(params.get("uri"))))

        server.add_method("skills/list", list_skills, extension=SKILLS)
        server.add_method("skills/get", get_skill, extension=SKILLS)
        if self.directory_read:
            server.add_method("resources/directory/read", directory, extension=SKILLS)
