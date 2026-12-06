import { z } from "zod";
import type { ServerContext } from "@modelcontextprotocol/server";
import { isRecord, type Awaitable, type Outcome } from "./types.js";

export interface TraceContext {
  traceparent: string;
  tracestate?: string | undefined;
  baggage?: string | undefined;
}
export const traceContextSchema: z.ZodType<TraceContext> = z.strictObject({
  traceparent: z.string().regex(/^00-(?!0{32}-)[0-9a-f]{32}-(?!0{16}-)[0-9a-f]{16}-[0-9a-f]{2}$/u),
  tracestate: z.string().max(512).optional(),
  baggage: z.string().max(8192).optional(),
});
export function propagateTrace(
  meta: Record<string, unknown>,
): Outcome<{ _meta: TraceContext }, "invalid_trace_context"> {
  const trace = traceContextSchema.safeParse(
    Object.fromEntries(
      ["traceparent", "tracestate", "baggage"]
        .filter((name) => Object.hasOwn(meta, name))
        .map((name) => [name, meta[name]]),
    ),
  );
  return trace.success
    ? { ok: true, _meta: trace.data }
    : { ok: false, reason: "invalid_trace_context" };
}
export function traceMeta(
  trace: TraceContext,
  meta: Record<string, unknown> = {},
): Record<string, unknown> {
  return { ...meta, ...traceContextSchema.parse(trace) };
}

// Only these dimension names AND values enter exported telemetry. Trace
// context remains in the propagation channel, not the attributes channel.
const methods = [
  "tools/call",
  "tools/list",
  "resources/read",
  "resources/list",
  "server/discover",
  "skills/list",
  "skills/get",
  "tasks/get",
  "tasks/update",
  "tasks/cancel",
  "subscriptions/listen",
  "other",
] as const;
const operations = ["execute_tool", "other"] as const;
const tools = ["summarize", "lookup", "other"] as const;
const errors = ["invalid_argument", "permission_denied", "internal", "other"] as const;
const outcomes = ["ok", "error", "cancelled"] as const;

export type TelemetryAttributes = {
  "mcp.method.name": (typeof methods)[number];
  "gen_ai.operation.name"?: (typeof operations)[number];
  "gen_ai.tool.name"?: (typeof tools)[number];
  "error.type"?: (typeof errors)[number];
  "blitz.outcome": (typeof outcomes)[number];
};
export function telemetryAttributes(data: Record<string, unknown>): Partial<TelemetryAttributes> {
  const project = <T extends readonly string[]>(rule: T, value: unknown): T[number] | undefined =>
    typeof value === "string" && rule.includes(value)
      ? (value as T[number])
      : rule.includes("other")
        ? ("other" as T[number])
        : undefined;
  const output: Partial<TelemetryAttributes> = {};
  const method = Object.hasOwn(data, "mcp.method.name")
    ? project(methods, data["mcp.method.name"])
    : undefined;
  const operation = Object.hasOwn(data, "gen_ai.operation.name")
    ? project(operations, data["gen_ai.operation.name"])
    : undefined;
  const tool = Object.hasOwn(data, "gen_ai.tool.name")
    ? project(tools, data["gen_ai.tool.name"])
    : undefined;
  const error = Object.hasOwn(data, "error.type") ? project(errors, data["error.type"]) : undefined;
  const outcome = project(outcomes, data["blitz.outcome"]);
  if (method !== undefined) output["mcp.method.name"] = method;
  if (operation !== undefined) output["gen_ai.operation.name"] = operation;
  if (tool !== undefined) output["gen_ai.tool.name"] = tool;
  if (error !== undefined) output["error.type"] = error;
  if (outcome !== undefined) output["blitz.outcome"] = outcome;
  return output;
}

export interface TelemetryObservation {
  attributes: TelemetryAttributes;
  durationMs: number;
}
export interface TelemetrySink {
  record(observation: TelemetryObservation): Awaitable<void>;
}

export interface ObservationOptions {
  toolName?: string;
  /** An application can map an error to a bounded category, never its message. */
  classifyError?: (error: unknown) => TelemetryAttributes["error.type"];
}
export function observe<A, R>(
  sink: TelemetrySink,
  handler: (args: A, ctx: ServerContext) => Awaitable<R>,
  options: ObservationOptions = {},
): (args: A, ctx: ServerContext) => Promise<R> {
  return async (args, ctx) => {
    const start = performance.now();
    const base: Record<string, unknown> = { "mcp.method.name": ctx.mcpReq.method };
    if (ctx.mcpReq.method === "tools/call") {
      base["gen_ai.operation.name"] = "execute_tool";
      if (options.toolName !== undefined) base["gen_ai.tool.name"] = options.toolName;
    }
    let outcome: TelemetryAttributes["blitz.outcome"] = "ok";
    try {
      const result = await handler(args, ctx);
      if (ctx.mcpReq.signal.aborted) outcome = "cancelled";
      else if (isRecord(result) && result.isError === true) outcome = "error";
      return result;
    } catch (error) {
      outcome = ctx.mcpReq.signal.aborted ? "cancelled" : "error";
      try {
        base["error.type"] = options.classifyError?.(error) ?? "internal";
      } catch {
        base["error.type"] = "internal";
      }
      throw error;
    } finally {
      const projected = telemetryAttributes(base);
      const attributes: TelemetryAttributes = {
        ...projected,
        "mcp.method.name": projected["mcp.method.name"] ?? "other",
        "blitz.outcome": outcome,
      };
      try {
        await sink.record({ attributes, durationMs: performance.now() - start });
      } catch {
        // Telemetry is deliberately best effort; it cannot change protocol outcomes.
      }
    }
  };
}

/** Minimal structural OpenTelemetry adapters; callers retain their own SDK and exporters. */
export interface TelemetryCounter {
  add(value: number, attributes: TelemetryAttributes): void;
}
export interface TelemetryHistogram {
  record(value: number, attributes: TelemetryAttributes): void;
}
export interface TelemetrySpan {
  setAttributes(attributes: TelemetryAttributes): void;
  end(): void;
}
export interface TelemetryTracer {
  startSpan(name: "mcp.request", options: { startTime: number }): TelemetrySpan;
}
export function otelSink(
  counter: TelemetryCounter,
  duration: TelemetryHistogram,
  tracer?: TelemetryTracer,
): TelemetrySink {
  return {
    record({ attributes, durationMs }) {
      // Re-project at the sink boundary even when invoked without observe().
      const projected = telemetryAttributes(attributes);
      const safe: TelemetryAttributes = {
        ...projected,
        "mcp.method.name": projected["mcp.method.name"] ?? "other",
        "blitz.outcome": projected["blitz.outcome"] ?? "error",
      };
      if (!Number.isFinite(durationMs) || durationMs < 0) return;
      counter.add(1, safe);
      duration.record(durationMs, safe);
      const span = tracer?.startSpan("mcp.request", { startTime: Date.now() - durationMs });
      if (span) {
        try {
          span.setAttributes(safe);
        } finally {
          span.end();
        }
      }
    },
  };
}
