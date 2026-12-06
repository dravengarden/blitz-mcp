"""Explicit preview composition on the released SDK transport."""

from __future__ import annotations

from collections.abc import Mapping

from starlette.applications import Starlette

from blitz_mcp.discovery import AiCatalog, ServerCard
from blitz_mcp.observability import Telemetry
from blitz_mcp.protocol import (
    VARIANT_META,
    CachePolicy,
    JsonObject,
    PolicyError,
    RequestContext,
    ResourceUri,
    ToolCall,
    object_value,
    string,
    wire,
)
from blitz_mcp.resources import (
    OverflowMiddleware,
    ResourceContent,
    ResourceRouter,
    Subscriptions,
    TemplateDescriptor,
    TemplateVariables,
)
from blitz_mcp.server import PrincipalResolver, Server, ToolBinding
from blitz_mcp.skills import SkillCatalog
from blitz_mcp.tasks import TaskManager

from .core import EXTENSIONS, FILES, FILESYSTEMS, INTERCEPTORS, VARIANTS
from .events import EventService
from .files import UploadRequired
from .filesystems import RevisionedFilesystem
from .interceptors import InterceptorChain
from .variants import VariantCatalog


class PreviewServer(Server):
    """Only this constructor enables experimental handlers. Both peers must opt in."""

    def __init__(
        self,
        name: str,
        *,
        preview: bool,
        version: str = "2.0.0",
        resources: ResourceRouter | None = None,
        skills: SkillCatalog | None = None,
        tasks: TaskManager | None = None,
        overflow: OverflowMiddleware | None = None,
        subscriptions: Subscriptions | None = None,
        principal: PrincipalResolver | None = None,
        schema_budget_bytes: int = 64 << 10,
        telemetry: Telemetry | None = None,
        files: bool = False,
        events: EventService | None = None,
        interceptors: InterceptorChain | None = None,
        variants: VariantCatalog | None = None,
        filesystem: RevisionedFilesystem | None = None,
    ) -> None:
        if not preview:
            raise PolicyError("preview_disabled")
        super().__init__(
            name,
            version,
            resources=resources,
            skills=skills,
            tasks=tasks,
            overflow=overflow,
            subscriptions=subscriptions,
            principal=principal,
            schema_budget_bytes=schema_budget_bytes,
            telemetry=telemetry,
            _allowed_preview=EXTENSIONS,
        )
        self._preview_events = events
        self._preview_interceptors = interceptors
        self._preview_variants = variants
        self._preview_fs = filesystem
        if files:
            self.advertise(FILES)
            self.add_result_type("upload_required", FILES, UploadRequired.model_validate)
        if events is not None:
            events.register(self)
        if interceptors is not None:
            interceptors.register(self)
        if variants is not None:
            self.advertise(
                VARIANTS,
                object_value(
                    {
                        "availableVariants": [wire(variant) for variant in variants.available],
                    }
                ),
            )
        if filesystem is not None:
            filesystem.register(self)

            async def read_file(
                ctx: RequestContext,
                uri: ResourceUri,
                _variables: TemplateVariables,
            ) -> ResourceContent:
                ctx.require(FILESYSTEMS)
                return (await filesystem.stat(ctx.principal, uri)).content

            self.resources.add_template(
                TemplateDescriptor(
                    name="Revisioned resource",
                    uri_template=filesystem.root.rstrip("/") + "/{+path}",
                ),
                read_file,
                root=filesystem.root,
            )

    def _tool_list_policy(self, request: RequestContext) -> CachePolicy:
        policy = super()._tool_list_policy(request)
        return policy.private() if self._preview_variants is not None else policy

    def _validate_request_meta(self, request: RequestContext) -> None:
        if VARIANT_META in request.meta:
            if self._preview_variants is None or not request.supports(VARIANTS):
                raise PolicyError("missing_client_capability")
            self._preview_variants.select(string(request.meta[VARIANT_META]))

    def _bindings(self, request: RequestContext) -> Mapping[str, ToolBinding]:
        bindings = super()._bindings(request)
        selected = request.meta.get(VARIANT_META)
        if not request.supports(VARIANTS):
            if selected is not None:
                raise PolicyError("missing_client_capability")
            return bindings
        if self._preview_variants is None:
            if selected is not None:
                raise PolicyError("unknown_variant")
            return bindings
        _, descriptors = self._preview_variants.select(
            string(selected) if selected is not None else None
        )
        result: dict[str, ToolBinding] = {}
        for descriptor in descriptors:
            binding = self._tools.get(descriptor.name)
            if binding is None:
                raise PolicyError("invalid_variants")
            if binding.extension is not None and not request.supports(binding.extension):
                continue
            if descriptor.name in result:
                raise PolicyError("duplicate_name")
            result[descriptor.name] = self._prepare_binding(
                descriptor, binding.handler, binding.extension
            )
        return result

    async def _before_tool(self, request: RequestContext, call: ToolCall) -> ToolCall:
        if self._preview_interceptors is None or not request.supports(INTERCEPTORS):
            return call
        arguments = object_value(
            await self._preview_interceptors.apply(request, "request", call.arguments)
        )
        return ToolCall.model_validate({**wire(call), "arguments": arguments})

    async def _after_tool(self, request: RequestContext, result: JsonObject) -> JsonObject:
        if self._preview_interceptors is None or not request.supports(INTERCEPTORS):
            return result
        return object_value(await self._preview_interceptors.apply(request, "response", result))

    def http_app(
        self,
        *,
        path: str = "/mcp",
        card: ServerCard | None = None,
        catalog: AiCatalog | None = None,
        max_request_bytes: int = 16 << 20,
        json_response: bool = True,
    ) -> Starlette:
        # The SDK forces SSE for subscriptions/listen. Draft event streams also
        # require SSE; opt-in servers with events choose streaming for all POSTs.
        return super().http_app(
            path=path,
            card=card,
            catalog=catalog,
            max_request_bytes=max_request_bytes,
            json_response=json_response and self._preview_events is None,
        )
