"""Filtered modern subscriptions on the SDK's bounded listen-stream engine."""

from __future__ import annotations

from collections.abc import Sequence

from mcp import types
from mcp.server.context import ServerRequestContext
from mcp.server.subscriptions import (
    InMemorySubscriptionBus,
    ListenHandler,
    ServerEvent,
    SubscriptionBus,
)
from mcp.shared.subscriptions import (
    event_from_wire,
    event_matches,
    event_to_notification,
)

from blitz_mcp.protocol import (
    SUBSCRIPTION_ID_META,
    JsonObject,
    ResourceUri,
    StrictModel,
    SubscriptionId,
    wire,
)


class SubscriptionFilter(StrictModel):
    tools_list_changed: bool | None = None
    prompts_list_changed: bool | None = None
    resources_list_changed: bool | None = None
    resource_subscriptions: list[ResourceUri] | None = None

    def intersect(self, supported: SubscriptionFilter) -> SubscriptionFilter:
        offered = set(supported.resource_subscriptions or ())
        uris = list(
            dict.fromkeys(uri for uri in self.resource_subscriptions or () if uri in offered)
        )
        return SubscriptionFilter(
            tools_list_changed=True
            if self.tools_list_changed and supported.tools_list_changed
            else None,
            prompts_list_changed=True
            if self.prompts_list_changed and supported.prompts_list_changed
            else None,
            resources_list_changed=True
            if self.resources_list_changed and supported.resources_list_changed
            else None,
            resource_subscriptions=uris or None,
        )

    def sdk(self) -> types.SubscriptionFilter:
        return types.SubscriptionFilter.model_validate(wire(self))


def notification_frames(
    subscription: SubscriptionId,
    requested: SubscriptionFilter,
    supported: SubscriptionFilter,
    events: Sequence[JsonObject],
) -> list[JsonObject]:
    """Project the ack and matching notification frames using the live event vocabulary."""
    honored = requested.intersect(supported).sdk()
    meta = {SUBSCRIPTION_ID_META: subscription.value}
    ack = types.SubscriptionsAcknowledgedNotification(
        params=types.SubscriptionsAcknowledgedNotificationParams(notifications=honored, _meta=meta),
    )
    frames = [{"jsonrpc": "2.0", **wire(ack)}]
    uris = frozenset(honored.resource_subscriptions or ())
    for data in events:
        method = data.get("method")
        if isinstance(method, str):
            event = event_from_wire(method, data)
            if event is not None and event_matches(honored, uris, event):
                frames.append({"jsonrpc": "2.0", **wire(event_to_notification(event, meta))})
    return frames


class Subscriptions:
    """One bus for an application's change notifications; streams are independently filtered.

    Only publish global list-change notifications here. A resource-update URI
    is delivered only when the server authorized that URI at subscription time.
    Close streams when their authorization scopes are revoked.
    """

    def __init__(
        self,
        bus: SubscriptionBus | None = None,
        *,
        max_subscriptions: int = 1024,
        max_buffered_events: int = 256,
    ) -> None:
        self._bus = bus or InMemorySubscriptionBus()
        self._listener = ListenHandler(
            self._bus,
            max_subscriptions=max_subscriptions,
            max_buffered_events=max_buffered_events,
        )

    async def publish(self, event: ServerEvent) -> None:
        await self._bus.publish(event)

    async def listen[L, R](
        self,
        ctx: ServerRequestContext[L, R],
        requested: SubscriptionFilter,
        supported: SubscriptionFilter,
    ) -> types.SubscriptionsListenResult:
        params = types.SubscriptionsListenRequestParams(
            notifications=requested.intersect(supported).sdk(),
        )
        return await self._listener(ctx, params)

    def close(self) -> None:
        self._listener.close()
