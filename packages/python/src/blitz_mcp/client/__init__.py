"""Composable stateless client using the official MCP SDK's transport/session layer."""

from __future__ import annotations

import uuid
from collections.abc import AsyncGenerator, AsyncIterator, Mapping, Sequence
from contextlib import asynccontextmanager
from typing import Self
from urllib.parse import urlsplit

import httpx2
from mcp import Client as SDKClient
from mcp import StdioServerParameters, types
from mcp.client import ClientExtension, ClientRequestContext, Transport, advertise
from mcp.client.streamable_http import streamable_http_client
from mcp.client.subscriptions import Subscription
from mcp.server import Server as SDKServer
from mcp.shared.subscriptions import ServerEvent, event_matches
from pydantic import ConfigDict, RootModel

from blitz_mcp.discovery import ServerCard, check_discover
from blitz_mcp.mrtr import InputHandler, InputRequest, InputRequired, MrtrClient
from blitz_mcp.observability import Telemetry, inject_context
from blitz_mcp.protocol import (
    DRAFT_ONLY_EXTENSIONS,
    SKILLS,
    TASKS,
    UI,
    VARIANT_META,
    VERSION,
    JsonObject,
    PolicyError,
    ResourceUri,
    SubscriptionId,
    ToolCall,
    object_value,
    objects,
    string,
    wire,
)
from blitz_mcp.resources import ResponseCache, SubscriptionFilter, content_bytes
from blitz_mcp.server import ResultValidator, Server
from blitz_mcp.skills import ApprovalStore, SkillClient
from blitz_mcp.tasks import TaskClient, task_created

type ClientTransport = str | Server | SDKServer[None] | StdioServerParameters | Transport

_CACHEABLE = frozenset(
    {
        "server/discover",
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "resources/read",
        "skills/list",
        "skills/get",
        "resources/directory/read",
        "prompts/list",
    }
)
_CORE = frozenset(
    {
        "server/discover",
        "ping",
        "tools/call",
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "resources/read",
        "prompts/list",
        "prompts/get",
        "completion/complete",
    }
)
_EXT_METHODS: Mapping[str, str] = {
    "skills/list": SKILLS,
    "skills/get": SKILLS,
    "resources/directory/read": SKILLS,
    "tasks/get": TASKS,
    "tasks/update": TASKS,
    "tasks/cancel": TASKS,
}


class _Request(types.Request[JsonObject, str]):
    pass


class _UriRequest(_Request):
    name_param = "uri"


class _TaskRequest(_Request):
    name_param = "taskId"


class _RawResult(RootModel[JsonObject]):
    model_config = ConfigDict(strict=True, hide_input_in_errors=True)


class SubscriptionStream:
    """An acknowledged SDK subscription, filtered again on the client boundary."""

    def __init__(
        self, subscription: Subscription, wanted: SubscriptionFilter, client: Client
    ) -> None:
        self._subscription = subscription
        self._client = client
        self.id = SubscriptionId(subscription.subscription_id)
        self.honored = SubscriptionFilter.model_validate(wire(subscription.honored))
        if wire(self.honored) != wire(wanted.intersect(self.honored)):
            raise PolicyError("invalid_subscription_filter")

    def __aiter__(self) -> AsyncIterator[ServerEvent]:
        return self._events()

    async def _events(self) -> AsyncIterator[ServerEvent]:
        supported = self.honored.sdk()
        uris = frozenset(supported.resource_subscriptions or ())
        async for event in self._subscription:
            if event_matches(supported, uris, event):
                self._client.invalidate_cache()
                yield event


class Client:
    """One async client per authorization context. Stable extensions are opt-in.

    Use an httpx2 client to configure a trusted transport/auth integration, or
    pass a stdio/in-memory SDK transport. No initialization or legacy fallback
    takes place. Custom extension methods and result discriminators are explicit.
    """

    def __init__(
        self,
        transport: ClientTransport,
        *,
        origin: str | None = None,
        authorization_scope: str | None = None,
        skills: bool = False,
        directory_read: bool = True,
        tasks: bool = False,
        apps: bool = False,
        input_handler: InputHandler | None = None,
        elicitation: bool = False,
        http_client: httpx2.AsyncClient | None = None,
        cache: ResponseCache | None = None,
        approvals: ApprovalStore | None = None,
        timeout_s: float = 30.0,
        max_input_rounds: int = 8,
        extensions: Mapping[str, JsonObject] | None = None,
        telemetry: Telemetry | None = None,
        _allowed_preview: frozenset[str] = frozenset(),
        _sdk_extensions: Sequence[ClientExtension] = (),
    ) -> None:
        if authorization_scope == "" or timeout_s <= 0:
            raise ValueError("Authorization scope and positive timeout are required")
        offered = {name: object_value(settings) for name, settings in (extensions or {}).items()}
        if skills:
            offered[SKILLS] = {"directoryRead": directory_read}
        if tasks:
            offered[TASKS] = {}
        if apps:
            offered[UI] = {"mimeTypes": ["text/html;profile=mcp-app"]}
        if (offered.keys() & DRAFT_ONLY_EXTENSIONS) - _allowed_preview:
            raise PolicyError("unsupported_extension")
        self._offered = offered
        self._allowed_preview = _allowed_preview
        self._methods = dict(_EXT_METHODS)
        self._result_types: dict[str, tuple[str, ResultValidator]] = {}
        if TASKS in offered:
            self._result_types["task"] = (TASKS, task_created)
        self._endpoint = transport if isinstance(transport, str) else None
        if isinstance(transport, str):
            parts = urlsplit(transport)
            if (
                parts.scheme not in ("http", "https")
                or not parts.hostname
                or parts.username
                or parts.password
                or parts.fragment
            ):
                raise ValueError("Expected an HTTP(S) endpoint without user information")
            sdk_transport = streamable_http_client(
                transport, http_client=http_client, terminate_on_close=False
            )
        else:
            if http_client is not None:
                raise ValueError("HTTP client is only valid with a URL")
            sdk_transport = transport.sdk if isinstance(transport, Server) else transport
        self._origin = origin or self._endpoint or ("inproc:" + uuid.uuid4().hex)
        self._scope = authorization_scope or ("anonymous:" + uuid.uuid4().hex)
        self._cache = cache if cache is not None else ResponseCache()
        self._telemetry = telemetry or Telemetry()
        self._input_handler = input_handler
        self._elicitation = elicitation or input_handler is not None
        self._mrtr = MrtrClient(self, input_handler, max_input_rounds) if input_handler else None

        # Advertise elicitation support only when explicitly configured. Raw
        # callers can handle input_required themselves; the SDK callback is
        # not used by our stateless MRTR driver.
        async def elicit(
            context: ClientRequestContext,
            params: types.ElicitRequestParams,
        ) -> types.ElicitResult:
            if self._input_handler is None:
                return types.ElicitResult(action="decline")
            item = InputRequest.model_validate(
                {"method": "elicitation/create", "params": wire(params)}
            )
            result = await self._input_handler("input", item)
            return types.ElicitResult.model_validate(wire(result))

        registered = {extension.identifier for extension in _sdk_extensions}
        if not registered <= offered.keys():
            raise ValueError("SDK extensions require explicit capability advertisement")
        self.sdk = SDKClient(
            sdk_transport,
            mode=VERSION,
            read_timeout_seconds=timeout_s,
            cache=None,
            extensions=[
                *_sdk_extensions,
                *(
                    advertise(name, settings)
                    for name, settings in offered.items()
                    if name not in registered
                ),
            ],
            elicitation_callback=elicit if elicitation or input_handler is not None else None,
        )
        self._entered = False
        self._negotiated: frozenset[str] = frozenset()
        self._discovery: JsonObject | None = None
        self.skills = SkillClient(
            self, origin=self._origin, principal=self._scope, approvals=approvals
        )
        self.tasks = TaskClient(self)

    @property
    def negotiated_extensions(self) -> frozenset[str]:
        return self._negotiated

    @property
    def discovery(self) -> JsonObject:
        if self._discovery is None:
            raise RuntimeError("Client is not connected")
        return object_value(self._discovery)

    def register_method(self, method: str, extension: str) -> None:
        if (
            self._entered
            or method in _CORE
            or method in self._methods
            or extension not in self._offered
        ):
            raise ValueError("Register an offered extension method before connection")
        self._methods[method] = extension

    def register_result(self, tag: str, extension: str, validator: ResultValidator) -> None:
        if (
            self._entered
            or tag in ("complete", "input_required")
            or tag in self._result_types
            or extension not in self._offered
        ):
            raise ValueError("Register an offered extension result before connection")
        self._result_types[tag] = (extension, validator)

    async def __aenter__(self) -> Self:
        if self._entered:
            raise RuntimeError("Client is already connected")
        await self.sdk.__aenter__()
        self._entered = True
        try:
            # Explicit mode adopts a synthetic version with no wire traffic.
            # Make exactly one modern discover call, and adopt only that result.
            await self.discover()
        except BaseException:
            await self.sdk.__aexit__(None, None, None)
            self._entered = False
            raise
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: object,
    ) -> None:
        self._entered = False
        self._negotiated = frozenset()
        self._discovery = None
        await self.sdk.__aexit__(exc_type, exc_value, traceback)

    async def discover(self, params: JsonObject | None = None) -> JsonObject:
        if not self._entered:
            raise RuntimeError("Use the async client context")
        result = await self._send("server/discover", object_value(params or {}))
        self._negotiated = check_discover(
            result, self._offered, allowed_extensions=self._allowed_preview
        )
        self.sdk.session.adopt(types.DiscoverResult.model_validate(result))
        self._discovery = object_value(result)
        return result

    async def server_card(self, *, http_client: httpx2.AsyncClient | None = None) -> ServerCard:
        """Read the well-known card relative to this endpoint (no automatic following)."""
        endpoint = self._endpoint
        if endpoint is None:
            raise ValueError("Server Cards require an HTTP endpoint")

        async def fetch(client: httpx2.AsyncClient) -> ServerCard:
            response = await client.get(
                endpoint.rstrip("/") + "/server-card", follow_redirects=False
            )
            response.raise_for_status()
            return ServerCard.model_validate_json(response.content)

        if http_client is not None:
            return await fetch(http_client)
        async with httpx2.AsyncClient() as client:
            return await fetch(client)

    def invalidate_cache(self) -> None:
        self._cache.invalidate(self._origin)

    def _check_method(self, method: str) -> None:
        if method in _CORE:
            return
        if (extension := self._methods.get(method)) is None:
            raise PolicyError("unsupported_method")
        if extension not in self._negotiated:
            raise PolicyError("missing_peer_capability")
        if method == "resources/directory/read":
            capabilities = object_value(self.discovery.get("capabilities"))
            settings = object_value(
                object_value(capabilities.get("extensions", {})).get(SKILLS, {})
            )
            if (
                self._offered.get(SKILLS, {}).get("directoryRead") is not True
                or settings.get("directoryRead") is not True
            ):
                raise PolicyError("unsupported")

    async def _send(
        self, method: str, params: JsonObject, *, timeout_s: float | None = None
    ) -> JsonObject:
        sender = self.sdk.session
        data = object_value(params)
        meta = object_value(data.get("_meta", {}))
        if VARIANT_META in meta and "io.modelcontextprotocol/variants" not in self._negotiated:
            raise PolicyError("unsupported_extension")
        tool = data.get("name")
        with self._telemetry.span(
            method,
            tool_name=tool if isinstance(tool, str) else None,
            kind="client",
            meta=meta,
        ):
            # Stamp the current client span (rather than its parent) into the
            # SDK request; the direct in-process path has no dispatcher span.
            meta = inject_context(meta)
            if meta:
                data["_meta"] = meta
            # Official SDK send_request stamps the modern envelope and validates core shapes.
            # Its typed tool convenience parser is intentionally bypassed so task/preview
            # extension discriminators and their fields survive.
            request_cls = _Request
            if method in ("skills/get", "resources/directory/read"):
                request_cls = _UriRequest
            elif method in ("tasks/get", "tasks/update", "tasks/cancel"):
                request_cls = _TaskRequest
            if method == "tools/list":
                result = wire(
                    await sender.list_tools(
                        params=types.PaginatedRequestParams.model_validate(data)
                    )
                )
            else:
                result = (
                    await sender.send_request(
                        request_cls(method=method, params=data),
                        _RawResult,
                        request_read_timeout_seconds=timeout_s,
                    )
                ).root
        tag = result.get("resultType")
        if tag == "input_required":
            if (
                method not in ("tools/call", "resources/read", "prompts/get")
                or not self._elicitation
            ):
                raise PolicyError("unsupported_result_type")
            InputRequired.model_validate(result)
        elif tag != "complete":
            if not isinstance(tag, str) or tag not in self._result_types or method != "tools/call":
                raise PolicyError("unsupported_result_type")
            extension, validator = self._result_types[tag]
            if extension not in self._negotiated:
                raise PolicyError("missing_peer_capability")
            validator(result)
        return result

    async def rpc(
        self, method: str, params: JsonObject | None = None, *, refresh: bool = False
    ) -> JsonObject:
        """Send one stateless RPC round; intermediate results remain explicit."""
        if not self._entered:
            raise RuntimeError("Use the async client context")
        self._check_method(method)
        data = object_value(params or {})
        if method == "tools/call":
            ToolCall.model_validate(data)
        if method == "server/discover":
            return await self.discover(data)
        cacheable = method in _CACHEABLE and not (
            {"requestState", "inputResponses", "_meta"} & data.keys()
        )
        # Metadata-bearing requests always reach the peer. tools/list is used
        # to install SDK x-mcp-header maps, so refresh it when required.
        key = self._cache.key(self._origin, method, data)
        if cacheable and not refresh and (hit := self._cache.get(key, self._scope)) is not None:
            return hit
        generation = self._cache.generation
        result = await self._send(method, data)
        if cacheable:
            self._cache.put(key, self._scope, result, generation=generation)
        return result

    async def call_tool(self, name: str, arguments: JsonObject | None = None) -> JsonObject:
        data: JsonObject = {"name": name, "arguments": arguments or {}}
        result = await self.rpc("tools/call", data)
        return (
            await self._mrtr.resolve("tools/call", data, result)
            if self._mrtr is not None
            else result
        )

    async def list_tools(self, *, refresh: bool = False) -> JsonObject:
        return await self.rpc("tools/list", refresh=refresh)

    async def read_resource(self, uri: ResourceUri) -> JsonObject:
        result = await self.rpc("resources/read", {"uri": uri})
        if self._mrtr is not None:
            return await self._mrtr.resolve("resources/read", {"uri": uri}, result)
        return result

    async def read_link(self, link: JsonObject) -> bytes:
        """Fetch a standard resource_link lazily and check returned URI/size."""
        if link.get("type") != "resource_link":
            raise PolicyError("invalid_resource_link")
        uri = ResourceUri(string(link.get("uri")))
        result = await self.read_resource(uri)
        contents = objects(result.get("contents"))
        if (
            result.get("resultType") != "complete"
            or len(contents) != 1
            or contents[0].get("uri") != uri
        ):
            raise PolicyError("uri_mismatch")
        raw = content_bytes(contents[0], max_bytes=64 << 20)
        size = link.get("size")
        if size is not None and (type(size) is not int or size != len(raw)):
            raise PolicyError("size_mismatch")
        return raw

    @asynccontextmanager
    async def listen(self, wanted: SubscriptionFilter) -> AsyncGenerator[SubscriptionStream]:
        if not self._entered:
            raise RuntimeError("Use the async client context")
        async with self.sdk.listen(
            tools_list_changed=wanted.tools_list_changed is True,
            prompts_list_changed=wanted.prompts_list_changed is True,
            resources_list_changed=wanted.resources_list_changed is True,
            resource_subscriptions=wanted.resource_subscriptions or (),
        ) as subscription:
            try:
                yield SubscriptionStream(subscription, wanted, self)
            finally:
                # Missed changes across a closed stream must not leave warm cache entries.
                self.invalidate_cache()
