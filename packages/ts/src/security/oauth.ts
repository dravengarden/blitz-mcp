import type { AuthInfo } from "@modelcontextprotocol/server";
import { z } from "zod";
import { compareStrings, type Awaitable, type Outcome } from "../types.js";
import {
  hasHeaderUnsafeCharacter,
  httpsUriSchema,
  isHttpsUri,
  SecurityError,
  uniqueItems,
} from "./common.js";

export const PROTECTED_RESOURCE_METADATA_PATH = "/.well-known/oauth-protected-resource" as const;

/** RFC 9728 protected resource metadata (wire names are snake_case). */
export interface ProtectedResourceMetadata {
  resource: string;
  authorization_servers: string[];
  scopes_supported?: string[] | undefined;
  bearer_methods_supported?: "header"[] | undefined;
}
export const protectedResourceMetadataSchema: z.ZodType<ProtectedResourceMetadata> = z.looseObject({
  resource: httpsUriSchema.refine((value) => !value.includes("#")),
  authorization_servers: z.array(httpsUriSchema).min(1).refine(uniqueItems),
  scopes_supported: z.array(z.string().min(1)).refine(uniqueItems).optional(),
  bearer_methods_supported: z.array(z.literal("header")).refine(uniqueItems).optional(),
});

/** RFC 8414 authorization server metadata subset required by MCP. PKCE S256 is mandatory. */
export interface AuthorizationServerMetadata {
  issuer: string;
  authorization_endpoint: string;
  token_endpoint: string;
  client_id_metadata_document_supported?: boolean | undefined;
  code_challenge_methods_supported: string[];
}
export const authorizationServerMetadataSchema: z.ZodType<AuthorizationServerMetadata> =
  z.looseObject({
    issuer: httpsUriSchema,
    authorization_endpoint: httpsUriSchema,
    token_endpoint: httpsUriSchema,
    client_id_metadata_document_supported: z.boolean().optional(),
    code_challenge_methods_supported: z
      .array(z.string())
      .refine((methods) => methods.includes("S256")),
  });

export function validateProtectedResourceMetadata(
  value: unknown,
): Outcome<{ metadata: ProtectedResourceMetadata }, "invalid_metadata"> {
  const parsed = protectedResourceMetadataSchema.safeParse(value);
  return parsed.success
    ? { ok: true, metadata: parsed.data }
    : { ok: false, reason: "invalid_metadata" };
}

export function validateAuthorizationServerMetadata(
  value: unknown,
): Outcome<{ metadata: AuthorizationServerMetadata }, "invalid_metadata"> {
  const parsed = authorizationServerMetadataSchema.safeParse(value);
  return parsed.success
    ? { ok: true, metadata: parsed.data }
    : { ok: false, reason: "invalid_metadata" };
}

/**
 * RFC 9728 well-known metadata URL: the well-known path is inserted between
 * the authority and the resource path. Throws `invalid_resource` for
 * non-HTTPS identifiers or identifiers with a query or fragment.
 */
export function protectedResourceMetadataUrl(resource: string): string {
  const match = /^(https:\/\/[^/?#@\s]+)(\/[^?#]*)?$/u.exec(resource);
  if (match === null || !isHttpsUri(resource)) throw new SecurityError("invalid_resource");
  const authority = match[1] ?? "";
  const path = match[2] ?? "";
  return authority + PROTECTED_RESOURCE_METADATA_PATH + (path === "/" ? "" : path);
}

/** Resource server policy. Values are placed in `WWW-Authenticate` headers. */
export interface AuthorizationPolicy {
  resource: string;
  /** URL of the protected resource metadata document. */
  resourceMetadata: string;
  requiredScopes: readonly string[];
}

/** Output of a trusted token verification hook. Only the first three fields are used by `authorize`. */
export interface AccessGrant {
  verified: boolean;
  audiences: readonly string[];
  scopes: readonly string[];
  issuer?: string | undefined;
  subject?: string | undefined;
  clientId?: string | undefined;
  /** Expiry in seconds since the Unix epoch. */
  expiresAt?: number | undefined;
  /** RFC 9449 `cnf.jkt` confirmation thumbprint. */
  confirmationJkt?: string | undefined;
}

export type AuthorizationDecision =
  | { status: 200 }
  | { status: 400; error: "invalid_request"; wwwAuthenticate: string }
  | { status: 401; wwwAuthenticate: string }
  | { status: 401; error: "invalid_token"; wwwAuthenticate: string }
  | { status: 403; error: "insufficient_scope"; wwwAuthenticate: string };

function policyValid(policy: AuthorizationPolicy): boolean {
  const text = (value: unknown): boolean =>
    typeof value === "string" && !hasHeaderUnsafeCharacter(value);
  return (
    text(policy.resource) &&
    text(policy.resourceMetadata) &&
    Array.isArray(policy.requiredScopes) &&
    policy.requiredScopes.every(text)
  );
}

/** Validate a policy and return a frozen copy; throws `invalid_policy`. */
export function authorizationPolicy(policy: AuthorizationPolicy): AuthorizationPolicy {
  if (!policyValid(policy)) throw new SecurityError("invalid_policy");
  return Object.freeze({
    resource: policy.resource,
    resourceMetadata: policy.resourceMetadata,
    requiredScopes: Object.freeze([...policy.requiredScopes]),
  });
}

function challenge(policy: AuthorizationPolicy, params: string): string {
  return "Bearer " + params + 'resource_metadata="' + policy.resourceMetadata + '"';
}

/** Challenge for a request that carried no bearer credentials. */
export function missingTokenChallenge(policy: AuthorizationPolicy): {
  status: 401;
  wwwAuthenticate: string;
} {
  if (!policyValid(policy)) throw new SecurityError("invalid_policy");
  return { status: 401, wwwAuthenticate: challenge(policy, "") };
}

function invalidToken(policy: AuthorizationPolicy): {
  status: 401;
  error: "invalid_token";
  wwwAuthenticate: string;
} {
  return {
    status: 401,
    error: "invalid_token",
    wwwAuthenticate: challenge(policy, 'error="invalid_token", '),
  };
}

/**
 * Decide on a verified grant. Audience binding is exact string equality
 * (RFC 8707); missing scopes produce a step-up challenge listing the sorted
 * required scopes. Throws `invalid_policy` for header-unsafe policy values.
 */
export function authorize(policy: AuthorizationPolicy, grant: AccessGrant): AuthorizationDecision {
  if (!policyValid(policy)) throw new SecurityError("invalid_policy");
  if (
    grant.verified !== true ||
    !Array.isArray(grant.audiences) ||
    !grant.audiences.includes(policy.resource)
  )
    return invalidToken(policy);
  const required = [...new Set(policy.requiredScopes)].sort(compareStrings);
  const scopes: readonly unknown[] = Array.isArray(grant.scopes) ? grant.scopes : [];
  if (!required.every((scope) => scopes.includes(scope)))
    return {
      status: 403,
      error: "insufficient_scope",
      wwwAuthenticate: challenge(
        policy,
        'error="insufficient_scope", scope="' + required.join(" ") + '", ',
      ),
    };
  return { status: 200 };
}

/** RFC 9207: the authorization response issuer must equal the selected issuer exactly. */
export function validateIssuer(expectedIssuer: string, iss: string | null | undefined): boolean {
  return typeof iss === "string" && iss.length > 0 && iss === expectedIssuer;
}

/** Render a refusal decision as an empty-bodied HTTP response. */
export function challengeResponse(
  decision: Exclude<AuthorizationDecision, { status: 200 }>,
): Response {
  return new Response(null, {
    status: decision.status,
    headers: { "WWW-Authenticate": decision.wwwAuthenticate, "Cache-Control": "no-store" },
  });
}

export interface TokenVerifierContext {
  request: Request;
  policy: AuthorizationPolicy;
}
/**
 * Trusted verification hook (JWT validation, introspection, ...). Return a
 * grant, or `null`/`undefined` (or throw) on failure. Blitz never parses tokens.
 */
export type TokenVerifier = (
  token: string,
  context: TokenVerifierContext,
) => Awaitable<AccessGrant | null | undefined>;

export interface BearerAuthOptions {
  policy: AuthorizationPolicy;
  verifyToken: TokenVerifier;
}
export interface BearerAuthContext {
  grant: AccessGrant;
  /** SDK projection; pass to `McpHttpHandler.fetch(request, { authInfo })`. */
  authInfo: AuthInfo;
}
export type AuthenticatedHandler = (
  request: Request,
  context: BearerAuthContext,
) => Awaitable<Response>;

type Credentials = { kind: "missing" } | { kind: "malformed" } | { kind: "token"; token: string };

function credentials(request: Request): Credentials {
  let url: URL;
  try {
    url = new URL(request.url);
  } catch {
    return { kind: "malformed" };
  }
  // RFC 6750 URI query parameters are not accepted.
  if (url.searchParams.has("access_token")) return { kind: "malformed" };
  const header = request.headers.get("authorization");
  if (header === null) return { kind: "missing" };
  const match = /^([!#$%&'*+.^_`|~0-9A-Za-z-]+)(?: (.*))?$/su.exec(header);
  if (match === null) return { kind: "malformed" };
  if (match[1]?.toLowerCase() !== "bearer") return { kind: "missing" };
  const token = match[2] ?? "";
  return /^[A-Za-z0-9\-._~+/]+=*$/u.test(token) ? { kind: "token", token } : { kind: "malformed" };
}

/**
 * Fetch API OAuth 2.1 resource server middleware. Missing credentials get a
 * 401 metadata challenge, malformed credentials (including query tokens) a
 * 400 `invalid_request`, failed verification a 401 `invalid_token`, and
 * missing scopes a 403 step-up challenge. Refusals have an empty body; the
 * token is never logged or echoed.
 */
export function withBearerAuth(
  handler: AuthenticatedHandler,
  options: BearerAuthOptions,
): (request: Request) => Promise<Response> {
  const policy = authorizationPolicy(options.policy);
  const verifyToken = options.verifyToken;
  if (typeof verifyToken !== "function") throw new SecurityError("invalid_policy");
  return async (request) => {
    const found = credentials(request);
    if (found.kind === "missing") return challengeResponse(missingTokenChallenge(policy));
    if (found.kind === "malformed")
      return challengeResponse({
        status: 400,
        error: "invalid_request",
        wwwAuthenticate: challenge(policy, 'error="invalid_request", '),
      });
    let grant: AccessGrant | null | undefined;
    try {
      grant = await verifyToken(found.token, { request, policy });
    } catch {
      grant = undefined;
    }
    if (grant === null || grant === undefined || typeof grant !== "object")
      return challengeResponse(invalidToken(policy));
    const decision = authorize(policy, grant);
    if (decision.status !== 200) return challengeResponse(decision);
    const authInfo: AuthInfo = {
      token: found.token,
      clientId: grant.clientId ?? "",
      scopes: [...grant.scopes],
      resourceMetadataUrl: policy.resourceMetadata,
      ...(URL.canParse(policy.resource) ? { resource: new URL(policy.resource) } : {}),
      ...(grant.expiresAt !== undefined ? { expiresAt: grant.expiresAt } : {}),
    };
    return handler(request, { grant, authInfo });
  };
}

export interface ProtectedResourceMetadataHandler {
  (request: Request): Promise<Response>;
  /** Well-known path served by this handler. */
  readonly path: string;
  /** Absolute well-known metadata URL (use as `resourceMetadata` in the policy). */
  readonly url: string;
}

/**
 * Serve RFC 9728 metadata as `application/json` for GET/HEAD at the
 * well-known path derived from `metadata.resource`. Metadata is validated
 * at construction (`invalid_metadata`, `invalid_resource`).
 */
export function protectedResourceMetadataHandler(
  metadata: ProtectedResourceMetadata,
): ProtectedResourceMetadataHandler {
  const parsed = protectedResourceMetadataSchema.safeParse(metadata);
  if (!parsed.success) throw new SecurityError("invalid_metadata");
  const url = protectedResourceMetadataUrl(parsed.data.resource);
  const path = new URL(url).pathname;
  const body = JSON.stringify(parsed.data);
  const handler = (request: Request): Promise<Response> => {
    let requestPath: string;
    try {
      requestPath = new URL(request.url).pathname;
    } catch {
      requestPath = "";
    }
    if (requestPath !== path) return Promise.resolve(new Response(null, { status: 404 }));
    if (request.method !== "GET" && request.method !== "HEAD")
      return Promise.resolve(new Response(null, { status: 405, headers: { Allow: "GET, HEAD" } }));
    return Promise.resolve(
      new Response(request.method === "HEAD" ? null : body, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
  };
  return Object.assign(handler, { path, url });
}
