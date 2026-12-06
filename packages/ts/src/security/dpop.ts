import { z } from "zod";
import { canonicalJson, type Awaitable, type Outcome } from "../types.js";
import { base64UrlSha256, httpsUriSchema, SecurityError } from "./common.js";

export type DpopAlgorithm = "ES256" | "ES384" | "RS256" | "PS256" | "EdDSA";
export type PublicJwk =
  | { kty: "EC"; crv: "P-256" | "P-384"; x: string; y: string }
  | { kty: "RSA"; n: string; e: string }
  | { kty: "OKP"; crv: "Ed25519"; x: string };

export interface DpopProofHeader {
  typ: "dpop+jwt";
  alg: DpopAlgorithm;
  jwk: PublicJwk;
}
export interface DpopProofClaims {
  jti: string;
  htm: string;
  htu: string;
  iat: number;
  ath?: string | undefined;
  nonce?: string | undefined;
}
/** A decoded DPoP proof (RFC 9449). Signature verification is a host hook. */
export interface DpopProof {
  header: DpopProofHeader;
  claims: DpopProofClaims;
}

const nonEmpty = z.string().min(1);
// Private or symmetric key members must not appear in the embedded key.
const privateMembers = {
  d: z.never().optional(),
  k: z.never().optional(),
  p: z.never().optional(),
  q: z.never().optional(),
};
export const publicJwkSchema: z.ZodType<PublicJwk> = z.discriminatedUnion("kty", [
  z.looseObject({
    ...privateMembers,
    kty: z.literal("EC"),
    crv: z.enum(["P-256", "P-384"]),
    x: nonEmpty,
    y: nonEmpty,
  }),
  z.looseObject({ ...privateMembers, kty: z.literal("RSA"), n: nonEmpty, e: nonEmpty }),
  z.looseObject({
    ...privateMembers,
    kty: z.literal("OKP"),
    crv: z.literal("Ed25519"),
    x: nonEmpty,
  }),
]);
export const dpopProofSchema: z.ZodType<DpopProof> = z.strictObject({
  header: z.looseObject({
    typ: z.literal("dpop+jwt"),
    alg: z.enum(["ES256", "ES384", "RS256", "PS256", "EdDSA"]),
    jwk: publicJwkSchema,
  }),
  claims: z.looseObject({
    jti: nonEmpty,
    htm: z.string().regex(/^[A-Z]+$/u),
    htu: httpsUriSchema,
    iat: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER),
    ath: z
      .string()
      .regex(/^[A-Za-z0-9_-]{43}$/u)
      .optional(),
    nonce: z.string().optional(),
  }),
});

export function validateDpopShape(proof: unknown): Outcome<{ proof: DpopProof }, "invalid_dpop"> {
  const parsed = dpopProofSchema.safeParse(proof);
  return parsed.success ? { ok: true, proof: parsed.data } : { ok: false, reason: "invalid_dpop" };
}

/** RFC 7638 JWK SHA-256 thumbprint (base64url, no padding). Throws `invalid_dpop`. */
export function jwkThumbprint(jwk: PublicJwk): string {
  const parsed = publicJwkSchema.safeParse(jwk);
  if (!parsed.success) throw new SecurityError("invalid_dpop");
  const key = parsed.data;
  const members =
    key.kty === "EC"
      ? { crv: key.crv, kty: key.kty, x: key.x, y: key.y }
      : key.kty === "RSA"
        ? { e: key.e, kty: key.kty, n: key.n }
        : { crv: key.crv, kty: key.kty, x: key.x };
  return base64UrlSha256(canonicalJson(members));
}

/** RFC 9449 `ath`: base64url SHA-256 of the ASCII access token. */
export function accessTokenHash(token: string): string {
  if (typeof token !== "string" || !/^[\x20-\x7e]*$/u.test(token))
    throw new TypeError("Expected an ASCII access token");
  return base64UrlSha256(token);
}

export interface DpopExpectation {
  /** HTTP method of the request, compared exactly with `htm`. */
  method: string;
  /** Request URL; query and fragment are ignored on both sides. */
  url: string;
  /** Current time in seconds since the Unix epoch. */
  now: number;
  /** Defaults to 300. */
  maxAgeSeconds?: number | undefined;
  /** Defaults to 60. */
  clockSkewSeconds?: number | undefined;
  accessToken?: string | undefined;
  nonce?: string | undefined;
  /** Expected `cnf.jkt` thumbprint of the token's bound key. */
  jkt?: string | undefined;
}
export type DpopBindingReason =
  | "invalid_dpop"
  | "dpop_method_mismatch"
  | "dpop_url_mismatch"
  | "dpop_stale"
  | "dpop_ath_mismatch"
  | "dpop_nonce_mismatch"
  | "dpop_key_mismatch";
export type DpopReason = DpopBindingReason | "dpop_signature" | "dpop_replay";

function withoutQuery(url: string): string {
  return url.split(/[?#]/u, 1)[0] ?? "";
}

/** Check a decoded proof against the request without any signature cryptography. */
export function verifyDpopBinding(
  proof: unknown,
  expectation: DpopExpectation,
): Outcome<{ proof: DpopProof }, DpopBindingReason> {
  const shape = validateDpopShape(proof);
  if (!shape.ok) return shape;
  const { header, claims } = shape.proof;
  if (claims.htm !== expectation.method) return { ok: false, reason: "dpop_method_mismatch" };
  if (
    typeof expectation.url !== "string" ||
    withoutQuery(claims.htu) !== withoutQuery(expectation.url)
  )
    return { ok: false, reason: "dpop_url_mismatch" };
  const maxAge = expectation.maxAgeSeconds ?? 300;
  const skew = expectation.clockSkewSeconds ?? 60;
  const now = expectation.now;
  if (
    !Number.isFinite(now) ||
    !Number.isFinite(maxAge) ||
    !Number.isFinite(skew) ||
    claims.iat > now + skew ||
    claims.iat < now - maxAge
  )
    return { ok: false, reason: "dpop_stale" };
  if (expectation.accessToken !== undefined) {
    let expected: string | undefined;
    try {
      expected = accessTokenHash(expectation.accessToken);
    } catch {
      expected = undefined;
    }
    if (expected === undefined || claims.ath !== expected)
      return { ok: false, reason: "dpop_ath_mismatch" };
  }
  if (expectation.nonce !== undefined && claims.nonce !== expectation.nonce)
    return { ok: false, reason: "dpop_nonce_mismatch" };
  if (expectation.jkt !== undefined && jwkThumbprint(header.jwk) !== expectation.jkt)
    return { ok: false, reason: "dpop_key_mismatch" };
  return { ok: true, proof: shape.proof };
}

/** Verifies the compact JWS signature with the embedded key; supplied by the host's JOSE library. */
export interface DpopSignatureVerifier {
  /** Must also confirm that `compactJws` decodes to `proof`. */
  verify(compactJws: string, proof: DpopProof): Awaitable<boolean>;
}
/** Atomically records a proof identifier; returns false when it was already seen. */
export interface DpopReplayGuard {
  checkAndStore(jti: string, expiresAt: number): Awaitable<boolean>;
}
export interface DpopHooks {
  signature: DpopSignatureVerifier;
  replay: DpopReplayGuard;
}

/**
 * Binding checks, then the signature hook (`dpop_signature`), then the replay
 * hook (`dpop_replay`). Hook exceptions fail closed.
 */
export async function verifyDpop(
  proof: unknown,
  compactJws: string,
  expectation: DpopExpectation,
  hooks: DpopHooks,
): Promise<Outcome<{ proof: DpopProof }, DpopReason>> {
  const bound = verifyDpopBinding(proof, expectation);
  if (!bound.ok) return bound;
  let signed = false;
  try {
    signed = (await hooks.signature.verify(compactJws, bound.proof)) === true;
  } catch {
    signed = false;
  }
  if (!signed) return { ok: false, reason: "dpop_signature" };
  let fresh = false;
  try {
    const expiresAt = bound.proof.claims.iat + (expectation.maxAgeSeconds ?? 300);
    fresh = (await hooks.replay.checkAndStore(bound.proof.claims.jti, expiresAt)) === true;
  } catch {
    fresh = false;
  }
  if (!fresh) return { ok: false, reason: "dpop_replay" };
  return bound;
}
