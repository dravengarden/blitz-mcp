"""OAuth 2.1 Resource Server decisions and metadata (RFC 9728, RFC 8414, RFC 9207).

The library never parses or validates access tokens itself. A host-supplied
verification hook turns a bearer token into an :class:`AccessGrant`; the
functions here only decide on that trusted outcome.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from typing import Self
from urllib.parse import urlsplit

from pydantic import BaseModel, ConfigDict, model_validator

from blitz_mcp.protocol import JsonValue, OpenModel, PolicyError, wire

from ._checks import is_header_safe, is_https_uri

PROTECTED_RESOURCE_METADATA_PATH = "/.well-known/oauth-protected-resource"
TOKEN_EXCHANGE_GRANT_TYPE = "urn:ietf:params:oauth:grant-type:token-exchange"
ACCESS_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:access_token"
REFRESH_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:refresh_token"
ID_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:id_token"
JWT_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:jwt"


class _OAuthModel(OpenModel):
    """OAuth metadata keeps its RFC snake_case member names on the wire."""

    model_config = ConfigDict(alias_generator=None)


def _unique(values: list[str]) -> bool:
    return len(set(values)) == len(values)


class ProtectedResourceMetadata(_OAuthModel):
    """RFC 9728 OAuth 2.0 Protected Resource Metadata."""

    resource: str
    authorization_servers: list[str]
    scopes_supported: list[str] | None = None
    bearer_methods_supported: list[str] | None = None

    @model_validator(mode="after")
    def _check(self) -> Self:
        if not is_https_uri(self.resource, fragment=False):
            raise ValueError("The resource must be an absolute HTTPS URI without fragment")
        servers = self.authorization_servers
        if not servers or not _unique(servers) or not all(map(is_https_uri, servers)):
            raise ValueError("Expected unique HTTPS authorization servers")
        scopes = self.scopes_supported
        if scopes is not None and (not _unique(scopes) or "" in scopes):
            raise ValueError("Expected unique nonempty scopes")
        methods = self.bearer_methods_supported
        if methods is not None and (not _unique(methods) or any(m != "header" for m in methods)):
            raise ValueError("Only the header bearer method is supported")
        return self


class AuthorizationServerMetadata(_OAuthModel):
    """The RFC 8414 members an MCP client relies on; PKCE S256 is mandatory."""

    issuer: str
    authorization_endpoint: str
    token_endpoint: str
    code_challenge_methods_supported: list[str]
    client_id_metadata_document_supported: bool | None = None

    @model_validator(mode="after")
    def _check(self) -> Self:
        if not all(
            map(is_https_uri, (self.issuer, self.authorization_endpoint, self.token_endpoint))
        ):
            raise ValueError("Expected HTTPS issuer and endpoints")
        if "S256" not in self.code_challenge_methods_supported:
            raise ValueError("PKCE S256 is required")
        return self


def _metadata[M: _OAuthModel](model: type[M], value: JsonValue | BaseModel) -> M:
    try:
        return model.model_validate(wire(value) if isinstance(value, BaseModel) else value)
    except ValueError as exc:
        raise PolicyError("invalid_metadata") from exc


def validate_protected_resource_metadata(
    value: JsonValue | ProtectedResourceMetadata,
) -> ProtectedResourceMetadata:
    """Decode and validate RFC 9728 metadata; refuse with ``invalid_metadata``."""
    return _metadata(ProtectedResourceMetadata, value)


def validate_authorization_server_metadata(
    value: JsonValue | AuthorizationServerMetadata,
) -> AuthorizationServerMetadata:
    """Decode and validate RFC 8414 metadata; refuse with ``invalid_metadata``."""
    return _metadata(AuthorizationServerMetadata, value)


def protected_resource_metadata_url(resource: str) -> str:
    """Derive the RFC 9728 well-known metadata URL for a resource identifier."""
    if "?" in resource or "#" in resource or not is_https_uri(resource):
        raise PolicyError("invalid_resource")
    parts = urlsplit(resource)
    path = "" if parts.path in ("", "/") else parts.path
    return f"{parts.scheme}://{parts.netloc}{PROTECTED_RESOURCE_METADATA_PATH}{path}"


def _header_value(value: object) -> bool:
    return isinstance(value, str) and value != "" and is_header_safe(value)


@dataclass(frozen=True, slots=True)
class AuthorizationPolicy:
    """The protected resource, its metadata URL and the scopes a request needs.

    Values are interpolated into ``WWW-Authenticate``; quotes, backslashes and
    non-printable or non-ASCII characters are refused with ``invalid_policy``.
    """

    resource: str
    resource_metadata: str
    required_scopes: tuple[str, ...] = ()

    def __post_init__(self) -> None:
        scopes = tuple(self.required_scopes)
        if not all(map(_header_value, (self.resource, self.resource_metadata, *scopes))):
            raise PolicyError("invalid_policy")
        object.__setattr__(self, "required_scopes", scopes)


@dataclass(frozen=True, slots=True)
class AccessGrant:
    """The outcome of a trusted token verification hook (never a client claim)."""

    verified: bool
    audiences: tuple[str, ...] = ()
    scopes: tuple[str, ...] = ()
    issuer: str | None = None
    subject: str | None = None
    expires_at: int | None = None
    confirmation_jkt: str | None = None
    claims: Mapping[str, JsonValue] = field(default_factory=dict[str, JsonValue], hash=False)


@dataclass(frozen=True, slots=True)
class AuthorizationDecision:
    """An HTTP status with an optional OAuth error and Bearer challenge."""

    status: int
    error: str | None = None
    www_authenticate: str | None = None

    @property
    def allowed(self) -> bool:
        return self.status == 200


def _challenge(policy: AuthorizationPolicy, *params: str) -> str:
    return "Bearer " + ", ".join((*params, f'resource_metadata="{policy.resource_metadata}"'))


def authorize(policy: AuthorizationPolicy, grant: AccessGrant) -> AuthorizationDecision:
    """Decide on a verified grant: exact audience binding, then required scopes."""
    if grant.verified is not True or policy.resource not in grant.audiences:
        return AuthorizationDecision(
            401, "invalid_token", _challenge(policy, 'error="invalid_token"')
        )
    required = sorted(set(policy.required_scopes))
    granted = set(grant.scopes)
    if not all(scope in granted for scope in required):
        return AuthorizationDecision(
            403,
            "insufficient_scope",
            _challenge(policy, 'error="insufficient_scope"', f'scope="{" ".join(required)}"'),
        )
    return AuthorizationDecision(200)


def missing_token_challenge(policy: AuthorizationPolicy) -> AuthorizationDecision:
    """The 401 challenge for a request without any bearer credentials."""
    return AuthorizationDecision(401, None, _challenge(policy))


def invalid_request_challenge(policy: AuthorizationPolicy) -> AuthorizationDecision:
    """The 400 challenge for malformed or duplicated credentials (RFC 6750 §3.1)."""
    return AuthorizationDecision(
        400, "invalid_request", _challenge(policy, 'error="invalid_request"')
    )


def validate_issuer(expected_issuer: str, iss: str | None) -> bool:
    """RFC 9207: the authorization response ``iss`` must equal the selected issuer."""
    return isinstance(iss, str) and iss != "" and iss == expected_issuer
