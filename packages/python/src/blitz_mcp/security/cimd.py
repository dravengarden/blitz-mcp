"""Stable Client ID Metadata Document checks (draft-ietf-oauth-client-id-metadata-document-00).

Inputs are decoded fetch outcomes; this module performs no network access.
Later drafts are only reachable when the caller explicitly passes a preview
validator (for example ``blitz_mcp.experimental.v2027_03_30.validate_cimd_fetch``).
"""

from __future__ import annotations

import re
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Protocol
from urllib.parse import unquote, urlsplit

from blitz_mcp.protocol import JsonObject, JsonValue, PolicyError

from ._checks import is_https_uri, is_nonempty_string, is_uri, unique_strings

STABLE_CIMD_DRAFT = "00"
_CLIENT_ID = re.compile(r"https://[^/@?#\s]+/[^?#\s]*(?:\?[^#\s]*)?")
_AUTH_METHODS = frozenset({"none", "private_key_jwt"})


@dataclass(frozen=True, slots=True)
class CimdFetch:
    """A decoded client metadata fetch: the document and how it was retrieved."""

    draft: str
    document: JsonObject
    requested_id: str
    fetched_id: str
    status: int
    redirected: bool


class CimdPreviewValidator(Protocol):
    """An explicitly supplied validator for a non-stable CIMD draft."""

    def __call__(
        self,
        *,
        draft: str,
        document: JsonObject,
        requested_id: str,
        fetched_id: str,
        status: int,
        redirected: bool,
    ) -> object: ...


def _valid_document(document: JsonValue) -> bool:
    if not isinstance(document, dict):
        return False
    client_id = document.get("client_id")
    if not isinstance(client_id, str) or _CLIENT_ID.fullmatch(client_id) is None:
        return False
    if not is_uri(client_id) or not is_nonempty_string(document.get("client_name")):
        return False
    redirects = unique_strings(document.get("redirect_uris"))
    if not redirects or not all(map(is_uri, redirects)):
        return False
    if "token_endpoint_auth_method" in document and (
        document["token_endpoint_auth_method"] not in _AUTH_METHODS
    ):
        return False
    for key in ("client_uri", "logo_uri", "jwks_uri"):
        if key in document and not is_https_uri(document[key]):
            return False
    if "client_secret" in document or "client_secret_expires_at" in document:
        return False
    if "token_endpoint_auth_methods_supported" in document:
        methods = unique_strings(document["token_endpoint_auth_methods_supported"])
        if methods is None or not set(methods) <= _AUTH_METHODS:
            return False
    return True


def validate_cimd_document(document: JsonValue) -> JsonObject:
    """Validate a draft-00 document; refuse with ``invalid_document``."""
    if not isinstance(document, dict) or not _valid_document(document):
        raise PolicyError("invalid_document")
    path = unquote(urlsplit(str(document["client_id"])).path)
    if any(segment in (".", "..") for segment in path.split("/")):
        raise PolicyError("invalid_document")
    return document


def check_cimd(
    fetch: CimdFetch,
    *,
    preview_validators: Mapping[str, CimdPreviewValidator] | None = None,
) -> None:
    """Accept a fetched document only when its identity and retrieval are exact.

    Order: unsupported draft, invalid document, identifier mismatch (no
    normalization), then a non-200 or redirected fetch.
    """
    if fetch.draft != STABLE_CIMD_DRAFT:
        preview = (preview_validators or {}).get(fetch.draft)
        if preview is None:
            raise PolicyError("unsupported_draft")
        preview(
            draft=fetch.draft,
            document=fetch.document,
            requested_id=fetch.requested_id,
            fetched_id=fetch.fetched_id,
            status=fetch.status,
            redirected=fetch.redirected,
        )
        return
    client_id = validate_cimd_document(fetch.document)["client_id"]
    if fetch.requested_id != client_id or fetch.fetched_id != client_id:
        raise PolicyError("identifier_mismatch")
    if fetch.status != 200 or fetch.redirected:
        raise PolicyError("invalid_fetch")
