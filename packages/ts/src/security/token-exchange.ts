import { z } from "zod";
import { compareStrings, type Outcome } from "../types.js";
import { isHttpsUri, SecurityError } from "./common.js";

export const TOKEN_EXCHANGE_GRANT_TYPE = "urn:ietf:params:oauth:grant-type:token-exchange" as const;
export const ACCESS_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:access_token" as const;
export const REFRESH_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:refresh_token" as const;
export const ID_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:id_token" as const;
export const JWT_TOKEN_TYPE = "urn:ietf:params:oauth:token-type:jwt" as const;

/** RFC 8693 token exchange request parameters. */
export interface TokenExchangeRequest {
  subjectToken: string;
  subjectTokenType: string;
  resource?: string | undefined;
  audience?: string | undefined;
  scopes?: readonly string[] | undefined;
  requestedTokenType?: string | undefined;
  actorToken?: string | undefined;
  actorTokenType?: string | undefined;
}

/** RFC 8693 token exchange response (wire names are snake_case). */
export interface TokenExchangeResponse {
  access_token: string;
  issued_token_type: string;
  token_type: string;
  expires_in?: number | undefined;
  scope?: string | undefined;
  refresh_token?: string | undefined;
}

/** Host adapter that performs the HTTP call to its authorization server. */
export interface TokenExchanger {
  exchange(request: TokenExchangeRequest): Promise<TokenExchangeResponse>;
}

function tokenType(value: unknown): boolean {
  return typeof value === "string" && /^urn:\S+$/u.test(value);
}

/**
 * Ordered `application/x-www-form-urlencoded` pairs for a token exchange.
 * Throws `invalid_token_exchange` for an invalid request.
 */
export function tokenExchangeForm(request: TokenExchangeRequest): [string, string][] {
  const fail = (): never => {
    throw new SecurityError("invalid_token_exchange");
  };
  if (typeof request.subjectToken !== "string" || request.subjectToken.length === 0) fail();
  if (!tokenType(request.subjectTokenType)) fail();
  if (
    request.resource !== undefined &&
    (!isHttpsUri(request.resource) || request.resource.includes("#"))
  )
    fail();
  if (request.audience !== undefined && typeof request.audience !== "string") fail();
  if (
    request.scopes !== undefined &&
    (!Array.isArray(request.scopes) ||
      !request.scopes.every((scope) => typeof scope === "string" && scope.length > 0))
  )
    fail();
  if (request.requestedTokenType !== undefined && !tokenType(request.requestedTokenType)) fail();
  if ((request.actorToken === undefined) !== (request.actorTokenType === undefined)) fail();
  if (
    request.actorToken !== undefined &&
    (typeof request.actorToken !== "string" ||
      request.actorToken.length === 0 ||
      !tokenType(request.actorTokenType))
  )
    fail();
  const form: [string, string][] = [
    ["grant_type", TOKEN_EXCHANGE_GRANT_TYPE],
    ["subject_token", request.subjectToken],
    ["subject_token_type", request.subjectTokenType],
  ];
  if (request.resource !== undefined) form.push(["resource", request.resource]);
  if (request.audience !== undefined) form.push(["audience", request.audience]);
  const scopes = [...new Set(request.scopes ?? [])].sort(compareStrings);
  if (scopes.length > 0) form.push(["scope", scopes.join(" ")]);
  if (request.requestedTokenType !== undefined)
    form.push(["requested_token_type", request.requestedTokenType]);
  if (request.actorToken !== undefined && request.actorTokenType !== undefined) {
    form.push(["actor_token", request.actorToken]);
    form.push(["actor_token_type", request.actorTokenType]);
  }
  return form;
}

/** Form body ready for `fetch`; see `tokenExchangeForm`. */
export function tokenExchangeBody(request: TokenExchangeRequest): URLSearchParams {
  return new URLSearchParams(tokenExchangeForm(request));
}

export const tokenExchangeResponseSchema: z.ZodType<TokenExchangeResponse> = z.looseObject({
  access_token: z.string().min(1),
  issued_token_type: z.string().min(1),
  token_type: z.string().min(1),
  expires_in: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER).optional(),
  scope: z.string().optional(),
  refresh_token: z.string().optional(),
});

export function validateTokenExchangeResponse(
  value: unknown,
): Outcome<{ response: TokenExchangeResponse }, "invalid_token_exchange"> {
  const parsed = tokenExchangeResponseSchema.safeParse(value);
  return parsed.success
    ? { ok: true, response: parsed.data }
    : { ok: false, reason: "invalid_token_exchange" };
}
