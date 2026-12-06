"""Explicit preview client and request-correlated event stream adapter."""

from __future__ import annotations

from collections.abc import AsyncGenerator, AsyncIterator, Iterable, Sequence
from contextlib import asynccontextmanager
from dataclasses import dataclass
from typing import Literal

import anyio
import httpx2
from anyio.streams.memory import MemoryObjectReceiveStream, MemoryObjectSendStream
from mcp.client import ClientExtension, NotificationBinding
from pydantic import Field

from blitz_mcp.client import Client, ClientTransport
from blitz_mcp.mrtr import InputHandler
from blitz_mcp.observability import Telemetry
from blitz_mcp.protocol import (
    SUBSCRIPTION_ID_META,
    VARIANT_META,
    JsonObject,
    Milliseconds,
    OpenModel,
    PolicyError,
    SubscriptionId,
    object_value,
    objects,
    wire,
)
from blitz_mcp.resources import ResponseCache
from blitz_mcp.skills import ApprovalStore

from .core import EVENTS, EXTENSIONS, FILES, FILESYSTEMS, INTERCEPTORS, VARIANTS
from .events import EventDeduplicator, EventOccurrence, EventQuery, EventType
from .files import UploadRequired


class EventActive(OpenModel):
    cursor: str | None
    truncated: bool
    heartbeat_ms: int = Field(gt=0)
    meta: JsonObject = Field(validation_alias="_meta", serialization_alias="_meta")


class PollResult(OpenModel):
    result_type: Literal["complete"]
    events: list[EventOccurrence]
    cursor: str | None
    truncated: bool
    has_more: bool
    next_poll_ms: Milliseconds
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


def _subscription_id(meta: JsonObject) -> SubscriptionId:
    value = meta.get(SUBSCRIPTION_ID_META)
    if not isinstance(value, str | int) or isinstance(value, bool):
        raise PolicyError("invalid_subscription_id")
    return SubscriptionId(value)


@dataclass(slots=True)
class _Inbox:
    send: MemoryObjectSendStream[EventOccurrence]
    receive: MemoryObjectReceiveStream[EventOccurrence]
    ready: anyio.Event
    dedup: EventDeduplicator
    active: EventActive | None = None
    failure: BaseException | None = None

    def finish(self, failure: BaseException | None = None) -> None:
        if self.failure is None:
            self.failure = failure
        self.ready.set()
        self.send.close()


class _EventExtension(ClientExtension):
    identifier = EVENTS

    def __init__(self) -> None:
        self.inbox: _Inbox | None = None

    async def _active(self, params: EventActive) -> None:
        inbox = self.inbox
        if inbox is None:
            return
        try:
            _subscription_id(params.meta)
            if inbox.active is not None:
                raise PolicyError("duplicate_stream_ack")
            inbox.active = params
            inbox.ready.set()
        except ValueError as exc:
            inbox.finish(exc)

    async def _event(self, params: EventOccurrence) -> None:
        inbox = self.inbox
        if inbox is None or inbox.failure is not None:
            return
        try:
            if inbox.active is None:
                raise PolicyError("missing_stream_ack")
            if _subscription_id(params.meta or {}) != _subscription_id(inbox.active.meta):
                return
            if inbox.dedup.accept(params):
                inbox.send.send_nowait(params)
        except anyio.WouldBlock:
            inbox.finish(PolicyError("event_buffer_limit"))
        except anyio.ClosedResourceError:
            return
        except ValueError as exc:
            inbox.finish(exc)

    def notifications(
        self,
    ) -> Sequence[NotificationBinding[EventActive] | NotificationBinding[EventOccurrence]]:
        return (
            NotificationBinding(
                method="notifications/events/active", params_type=EventActive, handler=self._active
            ),
            NotificationBinding(
                method="notifications/events/event",
                params_type=EventOccurrence,
                handler=self._event,
            ),
        )


class EventStream:
    def __init__(self, inbox: _Inbox) -> None:
        if inbox.active is None:
            raise PolicyError("missing_stream_ack")
        self.active = inbox.active
        self.id = _subscription_id(self.active.meta)
        self._inbox = inbox

    def __aiter__(self) -> AsyncIterator[EventOccurrence]:
        return self._iterate()

    async def _iterate(self) -> AsyncIterator[EventOccurrence]:
        async for event in self._inbox.receive:
            yield event
        if self._inbox.failure is not None:
            raise self._inbox.failure


class PreviewClient(Client):
    """Opt into draft extensions over the released transport (never implicit)."""

    def __init__(
        self,
        transport: ClientTransport,
        *,
        preview: bool,
        requested_extensions: Iterable[str] = EXTENSIONS,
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
        telemetry: Telemetry | None = None,
    ) -> None:
        if not preview:
            raise PolicyError("preview_disabled")
        requested = frozenset(requested_extensions)
        if not requested <= EXTENSIONS:
            raise PolicyError("unsupported_extension")
        self._event_extension = _EventExtension() if EVENTS in requested else None
        self._ack_timeout = timeout_s
        super().__init__(
            transport,
            origin=origin,
            authorization_scope=authorization_scope,
            skills=skills,
            directory_read=directory_read,
            tasks=tasks,
            apps=apps,
            input_handler=input_handler,
            elicitation=elicitation,
            http_client=http_client,
            cache=cache,
            approvals=approvals,
            timeout_s=timeout_s,
            max_input_rounds=max_input_rounds,
            telemetry=telemetry,
            extensions={name: {} for name in sorted(requested)},
            _allowed_preview=requested,
            _sdk_extensions=[self._event_extension] if self._event_extension is not None else (),
        )
        for extension, methods in (
            (EVENTS, ("events/list", "events/poll", "events/stream")),
            (INTERCEPTORS, ("interceptors/list",)),
            (FILESYSTEMS, ("resources/stat", "resources/write", "resources/delete")),
        ):
            if extension in requested:
                for method in methods:
                    self.register_method(method, extension)
        if FILES in requested:
            self.register_result("upload_required", FILES, UploadRequired.model_validate)

    async def variant_rpc(
        self,
        method: str,
        selected: str,
        params: JsonObject | None = None,
    ) -> JsonObject:
        if VARIANTS not in self.negotiated_extensions:
            raise PolicyError("missing_peer_capability")
        data = object_value(params or {})
        data["_meta"] = {**object_value(data.get("_meta", {})), VARIANT_META: selected}
        return await self.rpc(method, data)

    async def list_events(self) -> list[EventType]:
        result = await self.rpc("events/list")
        return [EventType.model_validate(event) for event in objects(result.get("events"))]

    async def poll_events(self, query: EventQuery) -> PollResult:
        result = await self.rpc("events/poll", {**wire(query), "cursor": query.cursor})
        return PollResult.model_validate(result)

    @asynccontextmanager
    async def stream_events(
        self,
        query: EventQuery,
        *,
        max_duration_s: float = 3600.0,
        max_buffered: int = 256,
    ) -> AsyncGenerator[EventStream]:
        """Open one event stream per client, with ack-first bounded delivery."""
        extension = self._event_extension
        if extension is None or EVENTS not in self.negotiated_extensions:
            raise PolicyError("missing_peer_capability")
        if extension.inbox is not None:
            raise PolicyError("event_stream_already_open")
        if max_duration_s <= 0 or max_buffered <= 0:
            raise ValueError("Invalid event stream limits")
        descriptor = next(
            (event for event in await self.list_events() if event.name == query.name), None
        )
        if descriptor is None or "push" not in descriptor.delivery:
            raise PolicyError("unsupported")
        if extension.inbox is not None:
            raise PolicyError("event_stream_already_open")
        send, receive = anyio.create_memory_object_stream[EventOccurrence](max_buffered)
        inbox = _Inbox(
            send, receive, anyio.Event(), EventDeduplicator(query.name, descriptor.payload_schema)
        )
        extension.inbox = inbox

        async def drive() -> None:
            try:
                await self._send(
                    "events/stream",
                    {**wire(query), "cursor": query.cursor},
                    timeout_s=max_duration_s,
                )
            except Exception as exc:
                inbox.finish(exc)
            finally:
                inbox.finish()

        try:
            async with anyio.create_task_group() as tasks:
                tasks.start_soon(drive)
                try:
                    with anyio.fail_after(self._ack_timeout):
                        await inbox.ready.wait()
                    if inbox.failure is not None:
                        raise inbox.failure
                    yield EventStream(inbox)
                finally:
                    tasks.cancel_scope.cancel()
        finally:
            extension.inbox = None
            send.close()
            receive.close()
