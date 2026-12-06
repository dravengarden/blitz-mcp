"""MCP 2026-07-28-only server composition on the official low-level SDK.

The SDK remains responsible for JSON-RPC, core method contracts, HTTP streaming,
stdio transport, and request dispatch. This facade adds policy and extensions,
not an alternate wire protocol or a mandatory application tool surface.
"""

from __future__ import annotations

from collections.abc import AsyncGenerator, Awaitable, Callable, Mapping
from contextlib import asynccontextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from typing import Protocol, cast

from mcp import stdio_server, types
from mcp.server import Server as SDKServer
from mcp.server.context import CallNext, HandlerResult, ServerRequestContext
from mcp.server.runner import modern_on_request
from mcp.shared.dispatcher import DispatchContext
from mcp.shared.exceptions import MCPError
from mcp.shared.inbound import InboundLadderRejection, classify_inbound_request
from mcp.shared.jsonrpc_dispatcher import JSONRPCDispatcher
from mcp.shared.transport_context import TransportContext
from mcp.types.methods import validate_server_result
from pydantic import ValidationError
from starlette.applications import Starlette
from starlette.datastructures import Headers
from starlette.requests import Request
from starlette.responses import JSONResponse, Response
from starlette.types import ASGIApp, Receive, Scope, Send

from .discovery import (
    AiCatalog,
    ServerCard,
    check_headers,
    discovery_routes,
    order_tools,
    routing_headers,
)
from .mrtr import FormParams, InputRequired
from .observability import Telemetry
from .protocol import (
    CLIENT_CAPABILITIES_META,
    DRAFT_ONLY_EXTENSIONS,
    TASKS,
    VARIANT_META,
    VERSION,
    VERSION_META,
    CachePolicy,
    JsonObject,
    JsonValue,
    PolicyError,
    RequestContext,
    ResourceUri,
    RpcHandler,
    Tool,
    ToolCall,
    ToolHandler,
    application_validator,
    extension_settings,
    object_value,
    string,
    wire,
)
from .resources import OverflowMiddleware, ResourceRouter, SubscriptionFilter, Subscriptions
from .skills import SkillCatalog
from .tasks import TaskManager, task_created

type SDKContext = ServerRequestContext[None, object]
type PrincipalResolver = Callable[[SDKContext], Awaitable[str]]
type StreamEmitter = Callable[[str, JsonObject], Awaitable[None]]
type StreamHandler = Callable[[RequestContext, JsonObject, StreamEmitter], Awaitable[JsonObject]]


class ResultValidator(Protocol):
    def __call__(self, result: JsonObject, /) -> object: ...


@dataclass(frozen=True, slots=True)
class ToolBinding:
    descriptor: Tool
    handler: ToolHandler
    output_schema: JsonObject | None
    extension: str | None = None


@asynccontextmanager
async def _lifespan(_server: SDKServer[None]) -> AsyncGenerator[None]:
    yield None


async def _anonymous(_ctx: SDKContext) -> str:
    return "anonymous"


_CONTEXT: ContextVar[RequestContext] = ContextVar("blitz_request_context")


class ModernHTTP:
    """ASGI entry gate: never permit the SDK's historical handshake/session transport."""

    def __init__(self, app: ASGIApp, *, path: str) -> None:
        self._app = app
        self._path = path.rstrip("/") or "/"

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] == "http" and (scope["path"].rstrip("/") or "/") == self._path:
            if scope["method"] != "POST":
                await Response(status_code=405, headers={"Allow": "POST"})(scope, receive, send)
                return
            headers = Headers(scope=scope)
            if (
                headers.get("mcp-protocol-version") != VERSION
                or "mcp-session-id" in headers
                or headers.get("mcp-method") == "initialize"
            ):
                await JSONResponse(
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {
                            "code": -32022,
                            "message": "Only MCP 2026-07-28 is served",
                            "data": {"supported": [VERSION]},
                        },
                    },
                    status_code=400,
                )(scope, receive, send)
                return
        await self._app(scope, receive, send)


def _overflow_schema(schema: JsonObject) -> JsonObject:
    # Rebase local JSON Pointers when embedding the inline schema in a union.
    # The original is still used to validate the result before spilling it.
    def rebase(value: JsonValue) -> JsonValue:
        if isinstance(value, dict):
            result = {key: rebase(child) for key, child in value.items()}
            ref = result.get("$ref")
            if isinstance(ref, str) and ref.startswith("#/"):
                result["$ref"] = "#/$defs/inline" + ref[1:]
            return result
        if isinstance(value, list):
            return [rebase(child) for child in value]
        return value

    return {
        "$defs": {"inline": rebase(schema)},
        "anyOf": [
            {"$ref": "#/$defs/inline"},
            {
                "type": "object",
                "properties": {
                    "overflow": {"const": True},
                    "sizeBytes": {"type": "integer", "minimum": 0},
                },
                "required": ["overflow", "sizeBytes"],
                "additionalProperties": False,
            },
        ],
    }


class Server:
    """Compose independent services and register async tools.

    Supply a trusted authorization-scope resolver for tenant-dependent
    services. The default is a single anonymous scope, suitable only for
    single-tenant/public servers. No request _meta value asserts identity.
    """

    def __init__(
        self,
        name: str,
        version: str = "2.0.0",
        *,
        resources: ResourceRouter | None = None,
        skills: SkillCatalog | None = None,
        tasks: TaskManager | None = None,
        overflow: OverflowMiddleware | None = None,
        subscriptions: Subscriptions | None = None,
        principal: PrincipalResolver | None = None,
        schema_budget_bytes: int = 64 << 10,
        telemetry: Telemetry | None = None,
        _allowed_preview: frozenset[str] = frozenset(),
    ) -> None:
        if not name or not version or schema_budget_bytes < 0:
            raise ValueError("Invalid server configuration")
        self.resources = resources or ResourceRouter()
        self.skills = skills
        self.tasks = tasks
        self.overflow = overflow
        self.subscriptions = subscriptions
        self._principal = principal or _anonymous
        self._budget = schema_budget_bytes
        self._telemetry = telemetry or Telemetry()
        self._allowed_preview = _allowed_preview
        self._tools: dict[str, ToolBinding] = {}
        self._extensions: dict[str, JsonObject] = {}
        self._method_extensions: dict[str, str] = {}
        self._alternate_results: dict[str, tuple[str, ResultValidator]] = {}
        self.sdk: SDKServer[None] = SDKServer[None](
            name,
            version=version,
            lifespan=_lifespan,
            get_tool_input_schema=self._tool_schema,
        )
        # Replace the SDK's default (unbounded method/tool-name) span middleware.
        self.sdk.middleware[:] = [self._request_boundary]
        self.sdk.add_request_handler("server/discover", types.RequestParams, self._discover)
        self.sdk.add_request_handler("tools/list", types.RequestParams, self._list_tools)
        self.sdk.add_request_handler("tools/call", types.RequestParams, self._call_tool)
        self.sdk.add_request_handler("resources/list", types.RequestParams, self._list_resources)
        self.sdk.add_request_handler(
            "resources/templates/list", types.RequestParams, self._list_templates
        )
        self.sdk.add_request_handler("resources/read", types.RequestParams, self._read_resource)
        if self.subscriptions is not None:
            self.sdk.add_request_handler(
                "subscriptions/listen",
                types.RequestParams,
                self._listen,
            )
        if skills is not None:
            skills.register(self)
        if tasks is not None:
            tasks.register(self)
            self.add_result_type("task", TASKS, task_created)

    def advertise(self, identifier: str, settings: JsonObject | None = None) -> None:
        if identifier in DRAFT_ONLY_EXTENSIONS and identifier not in self._allowed_preview:
            raise PolicyError("unsupported_extension")
        if "/" not in identifier or not identifier:
            raise ValueError("Expected a namespaced extension identifier")
        settings = object_value(settings or {})
        if identifier in self._extensions and settings != self._extensions[identifier]:
            raise ValueError("Conflicting extension settings")
        self._extensions[identifier] = settings
        self.sdk.extensions[identifier] = settings

    def add_method(self, method: str, handler: RpcHandler, *, extension: str) -> None:
        """Register an additive, per-request negotiated extension method."""
        if extension not in self._extensions or self.sdk.get_request_handler(method) is not None:
            raise ValueError("Extension must be advertised and method must be new")
        self._method_extensions[method] = extension

        async def dispatch(ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
            return await handler(_CONTEXT.get(), object_value(ctx.params or {}))

        self.sdk.add_request_handler(method, types.RequestParams, dispatch)

    def add_stream_method(self, method: str, handler: StreamHandler, *, extension: str) -> None:
        """Register an extension request with a request-scoped notification writer.

        The SDK's generic Notification model serializes extension notification
        methods exactly like core notifications. The SDK session's public
        writer accepts the same model shape at runtime; its type union currently
        names only core methods, so narrow the adaptation at this boundary.
        """
        if extension not in self._extensions or self.sdk.get_request_handler(method) is not None:
            raise ValueError("Extension must be advertised and method must be new")
        self._method_extensions[method] = extension

        async def dispatch(ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
            async def emit(notification_method: str, params: JsonObject) -> None:
                notification = types.Notification[JsonObject, str](
                    method=notification_method,
                    params=params,
                )
                await ctx.session.send_notification(
                    cast("types.ServerNotification", notification),
                    related_request_id=ctx.request_id,
                )

            return await handler(_CONTEXT.get(), object_value(ctx.params or {}), emit)

        self.sdk.add_request_handler(method, types.RequestParams, dispatch)

    def add_result_type(self, tag: str, extension: str, validator: ResultValidator) -> None:
        if (
            tag in ("complete", "input_required")
            or tag in self._alternate_results
            or extension not in self._extensions
        ):
            raise ValueError("Invalid or unadvertised result type")
        self._alternate_results[tag] = (extension, validator)

    def add_tool(
        self, descriptor: Tool, handler: ToolHandler, *, extension: str | None = None
    ) -> None:
        if descriptor.name in self._tools:
            raise PolicyError("duplicate_name")
        if extension is not None and extension not in self._extensions:
            raise PolicyError("unsupported_extension")
        binding = self._prepare_binding(descriptor, handler, extension)
        order_tools(
            [*(item.descriptor for item in self._tools.values()), binding.descriptor], self._budget
        )
        self._tools[descriptor.name] = binding

    def _prepare_binding(
        self, descriptor: Tool, handler: ToolHandler, extension: str | None = None
    ) -> ToolBinding:
        original_output = descriptor.output_schema
        if self.overflow is not None and original_output is not None:
            descriptor = Tool.model_validate(
                {
                    **wire(descriptor),
                    "outputSchema": _overflow_schema(original_output),
                }
            )
        return ToolBinding(
            descriptor.model_copy(deep=True),
            handler,
            object_value(original_output) if original_output is not None else None,
            extension,
        )

    def _bindings(self, request: RequestContext) -> Mapping[str, ToolBinding]:
        return {
            name: item
            for name, item in self._tools.items()
            if item.extension is None or request.supports(item.extension)
        }

    def _tool_list_policy(self, _request: RequestContext) -> CachePolicy:
        filtered = any(item.extension is not None for item in self._tools.values())
        return CachePolicy(ttl_ms=1000, cache_scope="private" if filtered else "public")

    def _validate_request_meta(self, _request: RequestContext) -> None:
        pass

    async def _before_tool(self, _request: RequestContext, call: ToolCall) -> ToolCall:
        return call

    async def _after_tool(self, _request: RequestContext, result: JsonObject) -> JsonObject:
        return result

    def _tool_schema(self, name: str) -> JsonObject | None:
        binding = self._tools.get(name)
        return object_value(binding.descriptor.input_schema) if binding else None

    async def _request_boundary(self, ctx: SDKContext, call_next: CallNext) -> HandlerResult:
        if ctx.request_id is None:
            # Modern cancellation is handled by the SDK transport.
            return None
        try:
            params = object_value(ctx.params or {})
            meta = object_value(params.get("_meta", {}))
            if (
                ctx.protocol_version != VERSION
                or meta.get(VERSION_META) != VERSION
                or ctx.method == "initialize"
            ):
                raise MCPError(
                    code=types.UNSUPPORTED_PROTOCOL_VERSION, message="Only MCP 2026-07-28 is served"
                )
            capabilities = object_value(meta.get(CLIENT_CAPABILITIES_META))
            extensions = extension_settings(capabilities)
            if (extensions.keys() & DRAFT_ONLY_EXTENSIONS) - self._allowed_preview or (
                VARIANT_META in meta and not self._allowed_preview
            ):
                raise PolicyError("unsupported_extension")
            if any(not isinstance(value, dict) for value in extensions.values()):
                raise PolicyError("invalid_capabilities")
            http_request: object = ctx.request
            if isinstance(http_request, Request):
                try:
                    check_headers(routing_headers(ctx.method, params), dict(http_request.headers))
                except PolicyError as exc:
                    raise MCPError(
                        code=types.HEADER_MISMATCH, message="Routing header mismatch"
                    ) from exc
            principal = await self._principal(ctx)
            if not principal:
                raise PolicyError("permission_denied")
            request = RequestContext(principal, ctx.method, capabilities, meta, ctx.request_id)
            self._validate_request_meta(request)
            if (required := self._method_extensions.get(ctx.method)) is not None:
                request.require(required)
            token = _CONTEXT.set(request)
            try:
                tool_name = params.get("name")
                with self._telemetry.span(
                    ctx.method,
                    meta=meta,
                    tool_name=tool_name if isinstance(tool_name, str) else None,
                ):
                    return await call_next(ctx)
            finally:
                _CONTEXT.reset(token)
        except MCPError:
            raise
        except PolicyError as exc:
            raise MCPError(code=types.INVALID_PARAMS, message=exc.reason) from None
        except (ValueError, ValidationError):
            raise MCPError(
                code=types.INVALID_PARAMS, message="Invalid request parameters"
            ) from None
        except Exception:
            # Never expose arbitrary handler exceptions, content or arguments to logs.
            raise MCPError(code=types.INTERNAL_ERROR, message="Internal server error") from None

    @staticmethod
    def _no_cursor(ctx: SDKContext) -> None:
        if (ctx.params or {}).get("cursor") is not None:
            raise PolicyError("invalid_cursor")

    async def _discover(self, _ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        request = _CONTEXT.get()
        capabilities = wire(self.sdk.get_capabilities(protocol_version=VERSION))
        # Preview-only ads may be visible only to peers that opted in.
        advertised = {
            key: value
            for key, value in self._extensions.items()
            if key not in DRAFT_ONLY_EXTENSIONS or request.supports(key)
        }
        if advertised:
            capabilities["extensions"] = object_value(advertised)
        else:
            capabilities.pop("extensions", None)
        return CachePolicy(
            ttl_ms=1000, cache_scope="private" if self._allowed_preview else "public"
        ).result(
            supportedVersions=[VERSION],
            capabilities=capabilities,
        )

    async def _list_tools(self, ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        self._no_cursor(ctx)
        request = _CONTEXT.get()
        catalog = order_tools(
            [binding.descriptor for binding in self._bindings(request).values()],
            self._budget,
        )
        return self._tool_list_policy(request).result(
            tools=[wire(tool) for tool in catalog.tools],
        )

    async def _call_tool(self, ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        request = _CONTEXT.get()
        call = ToolCall.model_validate(object_value(ctx.params or {}))
        binding = self._bindings(request).get(call.name)
        if binding is None:
            raise PolicyError("not_found")
        call = await self._before_tool(request, call)
        if not application_validator(binding.descriptor.input_schema).is_valid(call.arguments):
            raise PolicyError("invalid_argument")
        result = object_value(await self._after_tool(request, await binding.handler(request, call)))
        tag = result.get("resultType")
        if tag == "complete":
            if not isinstance(result.get("content"), list):
                raise PolicyError("invalid_tool_result")
            if (
                binding.output_schema is not None
                and result.get("isError") is not True
                and not application_validator(binding.output_schema).is_valid(
                    result.get("structuredContent")
                )
            ):
                raise PolicyError("invalid_tool_result")
            if self.overflow is not None:
                result = await self.overflow.apply(request, result)
        elif tag == "input_required":
            needed = InputRequired.model_validate(result)
            caps = object_value(request.capabilities.get("elicitation", {}))
            for item in needed.input_requests.values():
                mode = "form" if isinstance(item.params, FormParams) else "url"
                if not isinstance(caps.get(mode), dict):
                    raise PolicyError("missing_client_capability")
        elif isinstance(tag, str) and tag in self._alternate_results:
            extension, validator = self._alternate_results[tag]
            request.require(extension)
            validator(result)
        else:
            raise PolicyError("invalid_tool_result")
        if tag in ("complete", "input_required"):
            # Validate before returning to the SDK serializer; invalid result
            # diagnostics must not echo the handler's contents to SDK logs.
            try:
                validate_server_result("tools/call", VERSION, result)
            except ValueError:
                raise PolicyError("invalid_tool_result") from None
        return result

    async def _list_resources(self, ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        self._no_cursor(ctx)
        return self.resources.list_resources(_CONTEXT.get().principal)

    async def _list_templates(self, ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        self._no_cursor(ctx)
        return self.resources.list_templates(_CONTEXT.get().principal)

    async def _read_resource(self, ctx: SDKContext, _params: types.RequestParams) -> JsonObject:
        request = _CONTEXT.get()
        uri = ResourceUri(string(object_value(ctx.params or {}).get("uri")))
        if uri.startswith("skill://") and self.skills is not None:
            request.require("io.modelcontextprotocol/skills")
            return await self.skills.read(request, uri)
        try:
            return (await self.resources.resolve(request, uri)).result()
        except PolicyError as exc:
            if exc.reason != "not_found" or self.overflow is None:
                raise
            return await self.overflow.read(request, uri)

    async def _listen(
        self, ctx: SDKContext, _params: types.RequestParams
    ) -> types.SubscriptionsListenResult:
        assert self.subscriptions is not None
        request = _CONTEXT.get()
        wanted = SubscriptionFilter.model_validate(
            object_value(ctx.params or {}).get("notifications")
        )
        allowed: list[ResourceUri] = []
        for uri in wanted.resource_subscriptions or ():
            if uri.startswith("skill://"):
                if (
                    self.skills is not None
                    and request.supports("io.modelcontextprotocol/skills")
                    and await self.skills.can_read(request, uri)
                ):
                    allowed.append(uri)
            elif self.resources.can_read(request.principal, uri):
                allowed.append(uri)
        return await self.subscriptions.listen(
            ctx,
            wanted,
            SubscriptionFilter(
                tools_list_changed=True,
                resources_list_changed=True,
                resource_subscriptions=allowed,
            ),
        )

    def http_app(
        self,
        *,
        path: str = "/mcp",
        card: ServerCard | None = None,
        catalog: AiCatalog | None = None,
        max_request_bytes: int = 16 << 20,
        json_response: bool = True,
    ) -> Starlette:
        """Stateless HTTP plus optional read-only discovery documents."""
        if (card is None) != (catalog is None):
            raise ValueError("Supply both the Server Card and AI Catalog")
        routes = (
            discovery_routes(path, card, catalog)
            if card is not None and catalog is not None
            else []
        )
        app = self.sdk.streamable_http_app(
            streamable_http_path=path,
            json_response=json_response,
            stateless_http=True,
            max_request_body_size=max_request_bytes,
            custom_starlette_routes=routes,
        )
        app.add_middleware(ModernHTTP, path=path)
        return app

    async def serve_stdio(self) -> None:
        """Serve the SDK JSON-RPC dispatcher directly, without an era-selection loop."""
        async with stdio_server() as (read, write), self.sdk.lifespan(self.sdk) as state:
            dispatcher: JSONRPCDispatcher[TransportContext] = JSONRPCDispatcher(read, write)
            handle = modern_on_request(self.sdk, state)

            async def on_request(
                ctx: DispatchContext[TransportContext],
                method: str,
                params: Mapping[str, object] | None,
            ) -> JsonObject:
                verdict = classify_inbound_request({"method": method, "params": params})
                if isinstance(verdict, InboundLadderRejection):
                    raise MCPError(code=verdict.code, message=verdict.message, data=verdict.data)
                return object_value(await handle(ctx, method, params))

            async def on_notify(
                _ctx: DispatchContext[TransportContext],
                _method: str,
                _params: Mapping[str, object] | None,
            ) -> None:
                return None

            await dispatcher.run(on_request, on_notify)
