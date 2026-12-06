"""Draft event catalogs, cursor-based polling and per-subscription stream deduplication."""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from typing import Literal, Protocol, Self

import anyio
from pydantic import Field, field_validator, model_validator

from blitz_mcp.mrtr import wall_ms
from blitz_mcp.protocol import (
    INT53,
    SUBSCRIPTION_ID_META,
    JsonObject,
    Milliseconds,
    NonEmpty,
    OpenModel,
    PolicyError,
    Registrar,
    RequestContext,
    SubscriptionId,
    application_validator,
    complete,
    wire,
)
from blitz_mcp.tasks.state import timestamp_ms

from .core import EVENTS


class EventType(OpenModel):
    name: NonEmpty
    description: str
    delivery: list[Literal["poll", "push", "webhook"]] = Field(min_length=1)
    input_schema: JsonObject
    payload_schema: JsonObject
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @model_validator(mode="after")
    def _schema(self) -> Self:
        if len(set(self.delivery)) != len(self.delivery):
            raise ValueError("Duplicate event delivery mode")
        for schema in (self.input_schema, self.payload_schema):
            if schema.get("type") != "object":
                raise ValueError("Event schemas require object roots")
            application_validator(schema)
        return self


class EventOccurrence(OpenModel):
    event_id: NonEmpty
    name: NonEmpty
    timestamp: str
    data: JsonObject
    cursor: str | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @field_validator("timestamp")
    @classmethod
    def _timestamp(cls, value: str) -> str:
        timestamp_ms(value)
        return value


class EventDeduplicator:
    """One bounded set per subscription, with validation before remembering an id."""

    def __init__(
        self,
        name: str,
        payload_schema: JsonObject,
        *,
        seen: Sequence[str] = (),
        max_seen: int = 65_536,
    ) -> None:
        self._name = name
        self._validator = application_validator(payload_schema)
        self._seen = set(seen)
        self._limit = max_seen
        if max_seen <= 0 or len(self._seen) > max_seen:
            raise ValueError("Invalid event deduplication limit")

    @property
    def seen(self) -> tuple[str, ...]:
        return tuple(sorted(self._seen))

    def accept(self, event: EventOccurrence) -> bool:
        if (
            event.name != self._name
            or event.event_id in self._seen
            or not self._validator.is_valid(event.data)
        ):
            return False
        if len(self._seen) >= self._limit:
            raise PolicyError("event_deduplication_limit")
        self._seen.add(event.event_id)
        return True

    def filter(self, events: Sequence[EventOccurrence]) -> list[EventOccurrence]:
        return [event for event in events if self.accept(event)]


class EventQuery(OpenModel):
    name: NonEmpty
    cursor: str | None = None
    arguments: JsonObject = Field(default_factory=dict)
    max_age_ms: Milliseconds | None = None
    max_events: int = Field(default=100, ge=1, le=1000)
    heartbeat_ms: int = Field(default=1000, ge=1, le=INT53)
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


@dataclass(frozen=True, slots=True)
class EventPage:
    events: tuple[EventOccurrence, ...]
    cursor: str | None
    truncated: bool = False
    has_more: bool = False
    next_poll_ms: int = 1000

    def result(self) -> JsonObject:
        return complete(
            events=[wire(event) for event in self.events],
            cursor=self.cursor,
            truncated=self.truncated,
            hasMore=self.has_more,
            nextPollMs=self.next_poll_ms,
        )


class EventProvider(Protocol):
    async def list(self, ctx: RequestContext, /) -> Sequence[EventType]: ...

    async def poll(self, ctx: RequestContext, query: EventQuery) -> EventPage: ...


@dataclass(frozen=True, slots=True)
class _StoredEvent:
    sequence: int
    principal: str | None
    occurrence: EventOccurrence


class MemoryEventProvider:
    """Bounded synthetic/event-loop storage with opaque per-provider cursors."""

    def __init__(
        self,
        catalog: Sequence[EventType],
        *,
        max_entries: int = 4096,
        clock: Callable[[], int] = wall_ms,
    ) -> None:
        self._catalog = {event.name: event.model_copy(deep=True) for event in catalog}
        if len(self._catalog) != len(catalog) or max_entries <= 0:
            raise ValueError("Invalid event catalog/capacity")
        self._entries: list[_StoredEvent] = []
        self._sequence = 0
        self._max_entries = max_entries
        self._clock = clock
        self._lock = anyio.Lock()

    async def list(self, _ctx: RequestContext) -> Sequence[EventType]:
        return [event.model_copy(deep=True) for _, event in sorted(self._catalog.items())]

    async def publish(self, event: EventOccurrence, *, principal: str | None = None) -> None:
        descriptor = self._catalog.get(event.name)
        if descriptor is None or not application_validator(descriptor.payload_schema).is_valid(
            event.data
        ):
            raise PolicyError("invalid_event")
        async with self._lock:
            self._sequence += 1
            self._entries.append(
                _StoredEvent(self._sequence, principal, event.model_copy(deep=True))
            )
            if len(self._entries) > self._max_entries:
                self._entries.pop(0)

    async def poll(self, ctx: RequestContext, query: EventQuery) -> EventPage:
        descriptor = self._catalog.get(query.name)
        if descriptor is None or not application_validator(descriptor.input_schema).is_valid(
            query.arguments
        ):
            raise PolicyError("invalid_event_query")
        async with self._lock:
            if query.cursor is None:
                after = 0
            else:
                try:
                    after = int(query.cursor)
                    if after < 0 or after > self._sequence or str(after) != query.cursor:
                        raise ValueError("Invalid event cursor")
                except ValueError as exc:
                    raise PolicyError("invalid_cursor") from exc
            oldest = self._entries[0].sequence if self._entries else self._sequence + 1
            truncated = after < oldest - 1
            now = self._clock()
            matches = [
                entry
                for entry in self._entries
                if entry.sequence > after
                and entry.occurrence.name == query.name
                and (entry.principal is None or entry.principal == ctx.principal)
                and (
                    query.max_age_ms is None
                    or now - timestamp_ms(entry.occurrence.timestamp) <= query.max_age_ms
                )
            ]
            page = matches[: query.max_events]
            has_more = len(matches) > len(page)
            cursor = str(page[-1].sequence if has_more else self._sequence)
            return EventPage(
                tuple(entry.occurrence.model_copy(deep=True) for entry in page),
                cursor,
                truncated,
                has_more,
            )


type EventEmitter = Callable[[str, JsonObject], Awaitable[None]]


class StreamRegistrar(Registrar, Protocol):
    def add_stream_method(
        self,
        method: str,
        handler: Callable[[RequestContext, JsonObject, EventEmitter], Awaitable[JsonObject]],
        *,
        extension: str,
    ) -> None: ...


class EventService:
    """Register list, poll and stream on an explicitly opted-in server."""

    def __init__(self, provider: EventProvider) -> None:
        self.provider = provider

    async def stream(
        self, ctx: RequestContext, query: EventQuery, emit: EventEmitter
    ) -> JsonObject:
        ctx.require(EVENTS)
        if ctx.request_id is None:
            raise PolicyError("missing_request_id")
        sid = SubscriptionId(ctx.request_id)
        descriptor = next(
            (event for event in await self.provider.list(ctx) if event.name == query.name),
            None,
        )
        if descriptor is None or "push" not in descriptor.delivery:
            raise PolicyError("unsupported")
        dedup = EventDeduplicator(query.name, descriptor.payload_schema)
        meta: JsonObject = {SUBSCRIPTION_ID_META: sid.value}
        page = await self.provider.poll(ctx, query)
        await emit(
            "notifications/events/active",
            {
                "_meta": meta,
                "cursor": query.cursor,
                "truncated": page.truncated,
                "heartbeatMs": query.heartbeat_ms,
            },
        )
        while True:
            for event in dedup.filter(page.events):
                await emit(
                    "notifications/events/event",
                    {
                        **wire(event),
                        "cursor": event.cursor or page.cursor,
                        "_meta": meta,
                    },
                )
            query = EventQuery.model_validate({**wire(query), "cursor": page.cursor})
            if not page.has_more:
                await anyio.sleep(query.heartbeat_ms / 1000)
            page = await self.provider.poll(ctx, query)

    def register(self, server: StreamRegistrar) -> None:
        server.advertise(EVENTS)

        async def list_events(ctx: RequestContext, _params: JsonObject) -> JsonObject:
            return complete(events=[wire(event) for event in await self.provider.list(ctx)])

        async def poll(ctx: RequestContext, params: JsonObject) -> JsonObject:
            query = EventQuery.model_validate(params)
            return (await self.provider.poll(ctx, query)).result()

        async def stream(ctx: RequestContext, params: JsonObject, emit: EventEmitter) -> JsonObject:
            return await self.stream(ctx, EventQuery.model_validate(params), emit)

        server.add_method("events/list", list_events, extension=EVENTS)
        server.add_method("events/poll", poll, extension=EVENTS)
        server.add_stream_method("events/stream", stream, extension=EVENTS)
