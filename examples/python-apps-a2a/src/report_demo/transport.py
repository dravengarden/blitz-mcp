"""Small bounded HTTP helpers for the non-MCP example routes."""

from __future__ import annotations

from starlette.datastructures import Headers
from starlette.requests import Request
from starlette.responses import Response
from starlette.types import ASGIApp, Receive, Scope, Send


async def read_bounded(request: Request, limit: int) -> bytes:
    body = bytearray()
    async for chunk in request.stream():
        if len(body) + len(chunk) > limit:
            raise ValueError("Body exceeds limit")
        body.extend(chunk)
    return bytes(body)


class LocalOrigin:
    """Reject cross-origin browser requests; the example listens on loopback."""

    def __init__(self, app: ASGIApp, *, origin: str) -> None:
        self._app = app
        self._origin = origin

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] == "http":
            origin = Headers(scope=scope).get("origin")
            if origin is not None and origin != self._origin:
                await Response(status_code=403)(scope, receive, send)
                return
        await self._app(scope, receive, send)
