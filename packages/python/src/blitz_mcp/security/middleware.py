"""Starlette/ASGI bearer-token enforcement and the RFC 9728 metadata endpoint."""

from __future__ import annotations

import re
from collections.abc import Collection
from typing import Protocol
from urllib.parse import parse_qsl, urlsplit

from starlette.datastructures import Headers
from starlette.requests import HTTPConnection, Request
from starlette.responses import JSONResponse, Response
from starlette.routing import Route
from starlette.types import ASGIApp, Receive, Scope, Send

from blitz_mcp.protocol import PolicyError, wire

from .oauth import (
    AccessGrant,
    AuthorizationDecision,
    AuthorizationPolicy,
    ProtectedResourceMetadata,
    authorize,
    invalid_request_challenge,
    missing_token_challenge,
    protected_resource_metadata_url,
    validate_protected_resource_metadata,
)

GRANT_STATE_KEY = "access_grant"
# RFC 6750 b64token syntax.
_B64TOKEN = re.compile(r"[A-Za-z0-9\-._~+/]+=*")


class TokenVerifier(Protocol):
    """Host hook: verify a bearer token (signature, expiry, issuer, ...).

    Return a grant, or ``None`` / raise :class:`PolicyError` when the token is
    not acceptable. Implementations must never log the token.
    """

    async def verify(self, token: str, connection: HTTPConnection, /) -> AccessGrant | None: ...


def access_grant(connection: HTTPConnection) -> AccessGrant | None:
    """The grant attached by :class:`BearerAuthMiddleware`, when present."""
    grant: object = connection.scope.get("state", {}).get(GRANT_STATE_KEY)
    return grant if isinstance(grant, AccessGrant) else None


def bearer_token(scope: Scope) -> str | None:
    """Extract an RFC 6750 header token; ``None`` when no bearer credentials were sent.

    Raises :class:`PolicyError` (``invalid_request``) for duplicated headers,
    malformed bearer credentials, or an ``access_token`` query parameter.
    """
    query = scope.get("query_string", b"")
    if isinstance(query, bytes) and query:
        names = {name for name, _ in parse_qsl(query.decode("latin-1"), keep_blank_values=True)}
        if "access_token" in names:
            raise PolicyError("invalid_request")
    values = Headers(scope=scope).getlist("authorization")
    if not values:
        return None
    if len(values) > 1:
        raise PolicyError("invalid_request")
    scheme, _, rest = values[0].partition(" ")
    if scheme.lower() != "bearer":
        return None
    if _B64TOKEN.fullmatch(rest) is None:
        raise PolicyError("invalid_request")
    return rest


class BearerAuthMiddleware:
    """Require a verified, audience-bound bearer token with the policy's scopes.

    On success the :class:`AccessGrant` is stored in ``scope["state"]`` (and so
    ``request.state.access_grant``); otherwise the request is answered with the
    status, a ``WWW-Authenticate`` challenge and an empty body. The derived
    protected resource metadata path (and any ``public_paths``) stay reachable
    without a token. Lifespan events pass through; WebSocket handshakes are
    held to the same policy.
    """

    def __init__(
        self,
        app: ASGIApp,
        *,
        policy: AuthorizationPolicy,
        verifier: TokenVerifier,
        public_paths: Collection[str] = (),
    ) -> None:
        self._app = app
        self._policy = policy
        self._verifier = verifier
        metadata_path = urlsplit(protected_resource_metadata_url(policy.resource)).path
        self._public = frozenset((metadata_path, *public_paths))

    async def _decide(self, scope: Scope) -> tuple[AuthorizationDecision, AccessGrant | None]:
        try:
            token = bearer_token(scope)
        except PolicyError:
            return invalid_request_challenge(self._policy), None
        if token is None:
            return missing_token_challenge(self._policy), None
        try:
            grant = await self._verifier.verify(token, HTTPConnection(scope))
        except PolicyError:
            grant = None
        if grant is None:
            grant = AccessGrant(verified=False)
        decision = authorize(self._policy, grant)
        return decision, grant if decision.allowed else None

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        kind = scope["type"]
        if kind not in ("http", "websocket") or scope["path"] in self._public:
            await self._app(scope, receive, send)
            return
        decision, grant = await self._decide(scope)
        if grant is None:
            if kind == "websocket":
                await receive()
                await send({"type": "websocket.close", "code": 1008})
                return
            headers = (
                {"WWW-Authenticate": decision.www_authenticate} if decision.www_authenticate else {}
            )
            response = Response(status_code=decision.status, headers=headers)
            await response(scope, receive, send)
            return
        state: dict[str, object] = dict(scope.get("state", {}))
        state[GRANT_STATE_KEY] = grant
        await self._app({**scope, "state": state}, receive, send)


def protected_resource_metadata_route(
    metadata: ProtectedResourceMetadata,
) -> Route:
    """Serve RFC 9728 metadata at the well-known path derived from its resource."""
    document = wire(validate_protected_resource_metadata(metadata))
    path = urlsplit(protected_resource_metadata_url(metadata.resource)).path

    async def endpoint(_request: Request) -> JSONResponse:
        return JSONResponse(document)

    return Route(path, endpoint, methods=["GET"])
