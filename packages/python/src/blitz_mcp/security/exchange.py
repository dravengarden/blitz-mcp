"""OAuth 2.0 Token Exchange (RFC 8693) adapter interface.

The host implements the HTTP call to its authorization server; this module
only builds and checks the form and the response. Tokens never appear in
``repr`` output or refusal reasons.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Protocol

from blitz_mcp.protocol import INT53, JsonValue, PolicyError

from ._checks import is_https_uri, is_nonempty_string
from .oauth import TOKEN_EXCHANGE_GRANT_TYPE


@dataclass(frozen=True, slots=True)
class TokenExchangeRequest:
    subject_token: str = field(repr=False)
    subject_token_type: str
    resource: str | None = None
    audience: str | None = None
    scopes: tuple[str, ...] = ()
    requested_token_type: str | None = None
    actor_token: str | None = field(default=None, repr=False)
    actor_token_type: str | None = None


@dataclass(frozen=True, slots=True)
class TokenExchangeResponse:
    access_token: str = field(repr=False)
    issued_token_type: str
    token_type: str
    expires_in: int | None = None
    scope: str | None = None
    refresh_token: str | None = field(default=None, repr=False)


class TokenExchanger(Protocol):
    """Host hook: perform the token exchange with the authorization server."""

    async def exchange(self, request: TokenExchangeRequest, /) -> TokenExchangeResponse: ...


def _token_type(value: object) -> bool:
    return isinstance(value, str) and value.startswith("urn:") and len(value) > 4


def token_exchange_form(request: TokenExchangeRequest) -> list[tuple[str, str]]:
    """The ordered ``application/x-www-form-urlencoded`` pairs of the request."""
    valid = (
        is_nonempty_string(request.subject_token)
        and _token_type(request.subject_token_type)
        and (request.resource is None or is_https_uri(request.resource, fragment=False))
        and (request.audience is None or is_nonempty_string(request.audience))
        and all(is_nonempty_string(scope) and " " not in scope for scope in request.scopes)
        and (request.requested_token_type is None or _token_type(request.requested_token_type))
        and (request.actor_token is None) == (request.actor_token_type is None)
        and (request.actor_token is None or is_nonempty_string(request.actor_token))
        and (request.actor_token_type is None or _token_type(request.actor_token_type))
    )
    if not valid:
        raise PolicyError("invalid_token_exchange")
    form = [
        ("grant_type", TOKEN_EXCHANGE_GRANT_TYPE),
        ("subject_token", request.subject_token),
        ("subject_token_type", request.subject_token_type),
    ]
    optional = (
        ("resource", request.resource),
        ("audience", request.audience),
        ("scope", " ".join(sorted(set(request.scopes))) or None),
        ("requested_token_type", request.requested_token_type),
        ("actor_token", request.actor_token),
        ("actor_token_type", request.actor_token_type),
    )
    form.extend((name, value) for name, value in optional if value is not None)
    return form


def validate_token_exchange_response(value: JsonValue) -> TokenExchangeResponse:
    """Decode a token endpoint response; refuse with ``invalid_token_exchange``."""
    if not isinstance(value, dict):
        raise PolicyError("invalid_token_exchange")
    access_token = value.get("access_token")
    issued = value.get("issued_token_type")
    token_type = value.get("token_type")
    expires_in = value.get("expires_in")
    scope = value.get("scope")
    refresh_token = value.get("refresh_token")
    if not (
        isinstance(access_token, str)
        and access_token
        and isinstance(issued, str)
        and issued
        and isinstance(token_type, str)
        and token_type
        and (expires_in is None or (type(expires_in) is int and 0 <= expires_in <= INT53))
        and (scope is None or isinstance(scope, str))
        and (refresh_token is None or isinstance(refresh_token, str))
    ):
        raise PolicyError("invalid_token_exchange")
    return TokenExchangeResponse(
        access_token=access_token,
        issued_token_type=issued,
        token_type=token_type,
        expires_in=expires_in if isinstance(expires_in, int) else None,
        scope=scope if isinstance(scope, str) else None,
        refresh_token=refresh_token if isinstance(refresh_token, str) else None,
    )
