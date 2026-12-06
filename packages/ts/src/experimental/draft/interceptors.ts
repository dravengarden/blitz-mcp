import { z } from "zod";
import { compareStrings, canonicalJson, type Awaitable, type JsonValue } from "../../types.js";
import { requirePreview, type PreviewNegotiation } from "./core.js";

export type InterceptorPhase = "request" | "response";
export interface InterceptorDescriptor {
  name: string;
  type: "validation" | "mutation";
  hooks: { events: string[]; phase: InterceptorPhase }[];
  version?: string | undefined;
  description?: string | undefined;
  mode?: "active" | "audit" | undefined;
  failOpen?: boolean | undefined;
  priorityHint?: number | Partial<Record<InterceptorPhase, number | undefined>> | undefined;
  configSchema?: Record<string, unknown> | undefined;
  compat?: { minProtocol: string; maxProtocol?: string | undefined } | undefined;
}
const phase = z.enum(["request", "response"]);
const priority = z.number().int().min(-2147483648).max(2147483647);
export const interceptorSchema: z.ZodType<InterceptorDescriptor> = z.looseObject({
  name: z.string().min(1),
  type: z.enum(["validation", "mutation"]),
  hooks: z
    .array(
      z.object({
        events: z
          .array(z.string().min(1))
          .min(1)
          .refine((values) => new Set(values).size === values.length),
        phase,
      }),
    )
    .min(1),
  version: z.string().optional(),
  description: z.string().optional(),
  mode: z.enum(["active", "audit"]).optional(),
  failOpen: z.boolean().optional(),
  priorityHint: z
    .union([priority, z.object({ request: priority.optional(), response: priority.optional() })])
    .optional(),
  configSchema: z.record(z.string(), z.unknown()).optional(),
  compat: z
    .object({ minProtocol: z.string().min(1), maxProtocol: z.string().min(1).optional() })
    .optional(),
});
export interface InterceptorOrder {
  validators: string[];
  mutators: string[];
}
export function orderInterceptors(
  interceptors: readonly InterceptorDescriptor[],
  event: string,
  hookPhase: InterceptorPhase,
): InterceptorOrder {
  const descriptors = interceptors.map((item) => interceptorSchema.parse(item));
  if (new Set(descriptors.map((item) => item.name)).size !== descriptors.length)
    throw new TypeError("Duplicate interceptor");
  const matching = descriptors.filter((item) =>
    item.hooks.some(
      (hook) =>
        hook.phase === hookPhase && (hook.events.includes(event) || hook.events.includes("*")),
    ),
  );
  const rank = (item: InterceptorDescriptor): number =>
    typeof item.priorityHint === "number"
      ? item.priorityHint
      : (item.priorityHint?.[hookPhase] ?? 0);
  return {
    validators: matching
      .filter((item) => item.type === "validation")
      .map((item) => item.name)
      .sort(compareStrings),
    mutators: matching
      .filter((item) => item.type === "mutation")
      .sort((a, b) => rank(a) - rank(b) || compareStrings(a.name, b.name))
      .map((item) => item.name),
  };
}

export type Severity = "info" | "warn" | "error";
export interface ValidationDecision {
  interceptor: string;
  type: "validation";
  phase: InterceptorPhase;
  valid: boolean;
  severity?: Severity | undefined;
  messages?:
    | { message: string; path?: string | undefined; severity?: Severity | undefined }[]
    | undefined;
}
export interface MutationDecision {
  interceptor: string;
  type: "mutation";
  phase: InterceptorPhase;
  modified: boolean;
  payload: JsonValue;
}
const severity = z.enum(["info", "warn", "error"]);
export const validationDecisionSchema: z.ZodType<ValidationDecision> = z.looseObject({
  interceptor: z.string().min(1),
  type: z.literal("validation"),
  phase,
  valid: z.boolean(),
  severity: severity.optional(),
  payload: z.never().optional(),
  messages: z
    .array(
      z.object({ message: z.string(), path: z.string().optional(), severity: severity.optional() }),
    )
    .optional(),
});
export const mutationDecisionSchema: z.ZodType<MutationDecision> = z.looseObject({
  interceptor: z.string().min(1),
  type: z.literal("mutation"),
  phase,
  modified: z.boolean(),
  payload: z.json(),
});
export interface InterceptorImplementation {
  descriptor: InterceptorDescriptor;
  run(
    payload: JsonValue,
    phase: InterceptorPhase,
  ): Awaitable<ValidationDecision | MutationDecision>;
}
/** Local draft composition. Audit decisions never change the payload or accept/reject outcome. */
export async function runInterceptors(
  negotiated: PreviewNegotiation,
  interceptors: readonly InterceptorImplementation[],
  event: string,
  hookPhase: InterceptorPhase,
  payload: JsonValue,
): Promise<{ ok: true; payload: JsonValue } | { ok: false; interceptor: string }> {
  requirePreview(negotiated, "io.modelcontextprotocol/interceptors");
  const order = orderInterceptors(
    interceptors.map((i) => i.descriptor),
    event,
    hookPhase,
  );
  const byName = new Map(interceptors.map((i) => [i.descriptor.name, i]));
  let current = payload;
  for (const name of [...order.validators, ...order.mutators]) {
    const implementation = byName.get(name);
    if (!implementation) throw new Error("Missing interceptor");
    const descriptor = implementation.descriptor;
    try {
      const decision = await implementation.run(structuredClone(current), hookPhase);
      if (
        decision.interceptor !== name ||
        decision.phase !== hookPhase ||
        decision.type !== descriptor.type
      )
        throw new TypeError("Invalid interceptor decision");
      if (decision.type === "validation") {
        if (!validationDecisionSchema.parse(decision).valid && descriptor.mode !== "audit")
          return { ok: false, interceptor: name };
      } else {
        const parsed = mutationDecisionSchema.parse(decision);
        canonicalJson(parsed.payload);
        if (parsed.modified && descriptor.mode !== "audit") current = parsed.payload;
      }
    } catch {
      if (descriptor.mode !== "audit" && descriptor.failOpen !== true)
        return { ok: false, interceptor: name };
    }
  }
  return { ok: true, payload: current };
}
