"""DPoP proof checks (RFC 9449) on decoded proofs, with host signature/replay hooks.

The library performs no signature cryptography: a host JOSE library verifies
the compact JWS through :class:`DpopSignatureVerifier`.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import re
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from typing import Protocol

from blitz_mcp.protocol import INT53, JsonObject, JsonValue, PolicyError, canonical_bytes

from ._checks import is_https_uri, is_nonempty_string

DPOP_TYPE = "dpop+jwt"
DPOP_ALGORITHMS = frozenset({"ES256", "ES384", "RS256", "PS256", "EdDSA"})
_THUMBPRINT_MEMBERS: Mapping[str, tuple[str, ...]] = {
    "EC": ("crv", "kty", "x", "y"),
    "RSA": ("e", "kty", "n"),
    "OKP": ("crv", "kty", "x"),
}
_PRIVATE_MEMBERS = ("d", "k", "p", "q")
_METHOD = re.compile(r"[A-Z]+")
_ATH = re.compile(r"[A-Za-z0-9_-]{43}")


def _b64url(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


@dataclass(frozen=True, slots=True)
class DpopHeader:
    typ: str
    alg: str
    jwk: JsonObject


@dataclass(frozen=True, slots=True)
class DpopClaims:
    jti: str
    htm: str
    htu: str
    iat: int
    ath: str | None = None
    nonce: str | None = None


@dataclass(frozen=True, slots=True)
class DpopProof:
    """A decoded DPoP proof JWT (header and claims), not its encoded form."""

    header: DpopHeader
    claims: DpopClaims

    def to_json(self) -> JsonObject:
        claims: JsonObject = {
            "jti": self.claims.jti,
            "htm": self.claims.htm,
            "htu": self.claims.htu,
            "iat": self.claims.iat,
        }
        if self.claims.ath is not None:
            claims["ath"] = self.claims.ath
        if self.claims.nonce is not None:
            claims["nonce"] = self.claims.nonce
        header: JsonObject = {
            "typ": self.header.typ,
            "alg": self.header.alg,
            "jwk": dict(self.header.jwk),
        }
        return {"header": header, "claims": claims}


def _public_jwk(jwk: JsonValue) -> bool:
    if not isinstance(jwk, dict) or any(key in jwk for key in _PRIVATE_MEMBERS):
        return False
    kty = jwk.get("kty")
    if kty == "EC":
        return jwk.get("crv") in ("P-256", "P-384") and all(
            is_nonempty_string(jwk.get(key)) for key in ("x", "y")
        )
    if kty == "RSA":
        return all(is_nonempty_string(jwk.get(key)) for key in ("n", "e"))
    if kty == "OKP":
        return jwk.get("crv") == "Ed25519" and is_nonempty_string(jwk.get("x"))
    return False


def _valid_claims(claims: JsonObject) -> bool:
    iat = claims.get("iat")
    htm = claims.get("htm")
    ath = claims.get("ath")
    return (
        is_nonempty_string(claims.get("jti"))
        and isinstance(htm, str)
        and _METHOD.fullmatch(htm) is not None
        and is_https_uri(claims.get("htu"))
        and type(iat) is int
        and 0 <= iat <= INT53
        and ("ath" not in claims or (isinstance(ath, str) and _ATH.fullmatch(ath) is not None))
        and ("nonce" not in claims or isinstance(claims["nonce"], str))
    )


def validate_dpop_shape(proof: DpopProof | JsonValue) -> DpopProof:
    """Check the decoded proof shape (``DpopProofShape``); refuse with ``invalid_dpop``."""
    value = proof.to_json() if isinstance(proof, DpopProof) else proof
    if not isinstance(value, dict) or set(value) != {"header", "claims"}:
        raise PolicyError("invalid_dpop")
    header, claims = value["header"], value["claims"]
    if (
        not isinstance(header, dict)
        or header.get("typ") != DPOP_TYPE
        or header.get("alg") not in DPOP_ALGORITHMS
        or not _public_jwk(header.get("jwk"))
        or not isinstance(claims, dict)
        or not _valid_claims(claims)
    ):
        raise PolicyError("invalid_dpop")
    jwk, alg = header["jwk"], header["alg"]
    jti, htm, htu, iat = claims["jti"], claims["htm"], claims["htu"], claims["iat"]
    ath, nonce = claims.get("ath"), claims.get("nonce")
    if not (
        isinstance(jwk, dict)
        and isinstance(alg, str)
        and isinstance(jti, str)
        and isinstance(htm, str)
        and isinstance(htu, str)
        and isinstance(iat, int)
    ):
        raise PolicyError("invalid_dpop")
    return DpopProof(
        DpopHeader(DPOP_TYPE, alg, dict(jwk)),
        DpopClaims(
            jti=jti,
            htm=htm,
            htu=htu,
            iat=iat,
            ath=ath if isinstance(ath, str) else None,
            nonce=nonce if isinstance(nonce, str) else None,
        ),
    )


def jwk_thumbprint(jwk: Mapping[str, JsonValue]) -> str:
    """RFC 7638 SHA-256 thumbprint over the required public members (base64url)."""
    kty = jwk.get("kty")
    members = _THUMBPRINT_MEMBERS.get(kty) if isinstance(kty, str) else None
    if members is None or not all(is_nonempty_string(jwk.get(key)) for key in members):
        raise PolicyError("invalid_jwk")
    required: JsonObject = {key: jwk[key] for key in members}
    return _b64url(hashlib.sha256(canonical_bytes(required)).digest())


def access_token_hash(token: str) -> str:
    """The DPoP ``ath`` value: base64url SHA-256 of the ASCII access token."""
    try:
        raw = token.encode("ascii")
    except UnicodeEncodeError as exc:
        raise PolicyError("invalid_token") from exc
    return _b64url(hashlib.sha256(raw).digest())


@dataclass(frozen=True, slots=True)
class DpopExpectation:
    """What the resource server expects of a proof for this request."""

    method: str
    url: str
    now: int
    max_age_seconds: int = 300
    clock_skew_seconds: int = 60
    access_token: str | None = field(default=None, repr=False)
    nonce: str | None = None
    jkt: str | None = None


def _without_query(url: str) -> str:
    return url.split("#", 1)[0].split("?", 1)[0]


def verify_dpop_binding(proof: DpopProof | JsonValue, expectation: DpopExpectation) -> DpopProof:
    """Check shape, method, URL, freshness, token hash, nonce and key binding in order."""
    checked = validate_dpop_shape(proof)
    claims = checked.claims
    if claims.htm != expectation.method:
        raise PolicyError("dpop_method_mismatch")
    if _without_query(claims.htu) != _without_query(expectation.url):
        raise PolicyError("dpop_url_mismatch")
    if (
        claims.iat > expectation.now + expectation.clock_skew_seconds
        or claims.iat < expectation.now - expectation.max_age_seconds
    ):
        raise PolicyError("dpop_stale")
    if expectation.access_token is not None:
        expected = access_token_hash(expectation.access_token)
        if claims.ath is None or not hmac.compare_digest(claims.ath, expected):
            raise PolicyError("dpop_ath_mismatch")
    if expectation.nonce is not None and claims.nonce != expectation.nonce:
        raise PolicyError("dpop_nonce_mismatch")
    if expectation.jkt is not None and jwk_thumbprint(checked.header.jwk) != expectation.jkt:
        raise PolicyError("dpop_key_mismatch")
    return checked


class DpopSignatureVerifier(Protocol):
    """Host hook: verify the compact JWS signature with the embedded public JWK."""

    async def verify_signature(self, compact_jws: str, jwk: JsonObject, /) -> bool: ...


class DpopReplayGuard(Protocol):
    """Host hook: record a proof ``jti`` until ``expires_at``; ``False`` if already seen."""

    async def check_and_store(self, jti: str, expires_at: int, /) -> bool: ...


@dataclass(frozen=True, slots=True)
class DpopHooks:
    signature: DpopSignatureVerifier
    replay: DpopReplayGuard


class MemoryDpopReplayGuard:
    """A single-process replay cache; use a shared store across replicas."""

    def __init__(self, *, clock: Callable[[], int] = lambda: int(time.time())) -> None:
        self._seen: dict[str, int] = {}
        self._clock = clock

    async def check_and_store(self, jti: str, expires_at: int, /) -> bool:
        now = self._clock()
        self._seen = {key: until for key, until in self._seen.items() if until >= now}
        if jti in self._seen:
            return False
        self._seen[jti] = expires_at
        return True


async def verify_dpop(
    proof: DpopProof | JsonValue,
    compact_jws: str,
    expectation: DpopExpectation,
    hooks: DpopHooks,
) -> DpopProof:
    """Binding checks, then the signature hook, then the replay hook."""
    checked = verify_dpop_binding(proof, expectation)
    try:
        signed = await hooks.signature.verify_signature(compact_jws, checked.header.jwk)
    except ValueError:
        signed = False
    if signed is not True:
        raise PolicyError("dpop_signature")
    expires_at = checked.claims.iat + expectation.max_age_seconds
    if not await hooks.replay.check_and_store(checked.claims.jti, expires_at):
        raise PolicyError("dpop_replay")
    return checked
