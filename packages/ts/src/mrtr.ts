import {
  createRequestStateCodec,
  inputRequired,
  acceptedContent,
  type InputRequiredResult,
  type InputRequest,
  type InputRequests,
  type ServerContext,
  type RequestStateCodec,
  type ElicitInputParams,
  type ElicitRequestURLParams,
} from "@modelcontextprotocol/server";
import type {
  Client,
  ClientContext,
  ElicitRequestParams,
  ElicitResult,
} from "@modelcontextprotocol/client";
import { z } from "zod";
import {
  canonicalJson,
  continuationToken,
  type ContinuationToken,
  type Awaitable,
  type Outcome,
} from "./types.js";

export interface ContinuationBinding {
  principal: string;
  method: string;
  name: string;
}
export interface ContinuationClaims extends ContinuationBinding {
  issuedAtMs: number;
  expiresAtMs: number;
}
export const continuationClaimsSchema: z.ZodType<ContinuationClaims> = z.strictObject({
  principal: z.string().min(1),
  method: z.string().min(1),
  name: z.string().min(1),
  issuedAtMs: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER),
  expiresAtMs: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER),
});
export type ContinuationReason =
  | "invalid_continuation"
  | "expired_or_not_yet_valid"
  | "binding_mismatch";

/** Check time and context only after the codec's authenticity check succeeds. */
export function checkContinuation(
  claims: unknown,
  authenticated: boolean,
  binding: ContinuationBinding,
  nowMs: number,
): Outcome<Record<never, never>, ContinuationReason> {
  const result = continuationClaimsSchema.safeParse(claims);
  if (!authenticated || !result.success) return { ok: false, reason: "invalid_continuation" };
  const value = result.data;
  if (!Number.isSafeInteger(nowMs) || nowMs < value.issuedAtMs || nowMs >= value.expiresAtMs)
    return { ok: false, reason: "expired_or_not_yet_valid" };
  if (
    value.principal !== binding.principal ||
    value.method !== binding.method ||
    value.name !== binding.name
  ) {
    return { ok: false, reason: "binding_mismatch" };
  }
  return { ok: true };
}
export interface ContinuationCodecOptions<S extends z.ZodType> {
  key: Uint8Array;
  ttlMs: number;
  principal: (context: ServerContext) => string;
  payloadSchema: S;
  now?: () => number;
}
interface SealedState<T> {
  claims: ContinuationClaims;
  payload: T;
}

/**
 * Stateless signed state atop the official SDK HMAC codec. The state is NOT
 * encrypted; only non-sensitive JSON should be placed in payloads. A
 * principal must denote the entire trusted authorization context. To verify
 * tool/application binding always call resume with the handler's own name.
 */
export class ContinuationCodec<S extends z.ZodType> {
  readonly #codec: RequestStateCodec<unknown>;
  readonly #principal: (context: ServerContext) => string;
  readonly #ttl: number;
  readonly #schema: S;
  readonly #now: () => number;

  constructor(options: ContinuationCodecOptions<S>) {
    if (options.key.byteLength < 32 || !Number.isSafeInteger(options.ttlMs) || options.ttlMs <= 0)
      throw new RangeError("Invalid continuation key or lifetime");
    this.#principal = options.principal;
    this.#ttl = options.ttlMs;
    this.#schema = options.payloadSchema;
    this.#now = options.now ?? Date.now;
    this.#codec = createRequestStateCodec({
      key: Uint8Array.from(options.key),
      ttlSeconds: Math.ceil(options.ttlMs / 1000) + 1,
      bind: (ctx) => canonicalJson([this.#principal(ctx), ctx.mcpReq.method]),
    });
  }

  async mint(
    context: ServerContext,
    name: string,
    payload: z.output<S>,
  ): Promise<ContinuationToken> {
    const issuedAtMs = this.#now();
    const claims = continuationClaimsSchema.parse({
      principal: this.#principal(context),
      method: context.mcpReq.method,
      name,
      issuedAtMs,
      expiresAtMs: issuedAtMs + this.#ttl,
    });
    const value: unknown = await this.#schema.parseAsync(payload);
    canonicalJson(value);
    return continuationToken(await this.#codec.mint({ claims, payload: value }, context));
  }

  async #decode(value: unknown): Promise<SealedState<z.output<S>>> {
    const object = z.strictObject({
      claims: continuationClaimsSchema,
      payload: z.unknown(),
    });
    const state = await object.parseAsync(value);
    return { claims: state.claims, payload: await this.#schema.parseAsync(state.payload) };
  }

  /** Install as ServerOptions.requestState.verify. Invalid states are rejected before handler entry. */
  readonly verify: (state: string, context: ServerContext) => Promise<SealedState<z.output<S>>> =
    async (state, context) => {
      const verified = await this.#decode(await this.#codec.verify(state, context));
      const outcome = checkContinuation(
        verified.claims,
        true,
        {
          principal: this.#principal(context),
          method: context.mcpReq.method,
          name: verified.claims.name,
        },
        this.#now(),
      );
      if (!outcome.ok) throw new Error(outcome.reason);
      return verified;
    };

  /** Decode the verified state from the SDK context; reject a replay against another application name. */
  async resume(context: ServerContext, name: string): Promise<z.output<S> | undefined> {
    const value = context.mcpReq.requestState();
    if (value === undefined) return undefined;
    const state = await this.#decode(value);
    const outcome = checkContinuation(
      state.claims,
      true,
      { principal: this.#principal(context), method: context.mcpReq.method, name },
      this.#now(),
    );
    if (!outcome.ok) throw new Error(outcome.reason);
    return state.payload;
  }
}

export function formRequest(
  message: string,
  schema: ElicitInputParams["requestedSchema"],
): InputRequest {
  if (!message) throw new TypeError("Elicitation message is required");
  return inputRequired.elicit({ message, requestedSchema: schema, mode: "form" });
}
export function urlRequest(message: string, url: string): InputRequest {
  const params: Omit<ElicitRequestURLParams, "mode" | "elicitationId"> = {
    message: z.string().min(1).parse(message),
    url: z
      .url()
      .refine((value) => /^https:\/\/[^\s]+$/u.test(value))
      .parse(url),
  };
  return inputRequired.elicitUrl(params);
}
export function requireInput(
  requestState: ContinuationToken,
  inputRequests?: InputRequests,
): InputRequiredResult {
  return inputRequired({ requestState, ...(inputRequests !== undefined ? { inputRequests } : {}) });
}

/** Explicit host-side action handler; the SDK drives and bounds MRTR retries. */
export function registerElicitation(
  client: Client,
  modes: { form?: boolean; url?: boolean },
  handler: (params: ElicitRequestParams, context: ClientContext) => Awaitable<ElicitResult>,
): void {
  if (!modes.form && !modes.url) throw new TypeError("Select an elicitation mode");
  client.registerCapabilities({
    elicitation: {
      ...(modes.form ? { form: {} } : {}),
      ...(modes.url ? { url: {} } : {}),
    },
  });
  client.setRequestHandler("elicitation/create", (request, context) => {
    if (request.params.mode === "url" ? !modes.url : !modes.form)
      throw new Error("Elicitation mode not enabled");
    return handler(request.params, context);
  });
}
export { acceptedContent };
export type { InputRequest, InputRequests, InputRequiredResult, ElicitResult, ElicitRequestParams };
