import { z } from "zod";
import type { ValidateFunction } from "ajv";
import { compileApplicationSchema, validApplicationSchema } from "../../internal/json-schema.js";
import { compareStrings, type SubscriptionId } from "../../types.js";
import { requirePreview, type PreviewNegotiation } from "./core.js";

export interface EventType {
  name: string;
  description: string;
  delivery: ("poll" | "push" | "webhook")[];
  inputSchema: Record<string, unknown>;
  payloadSchema: Record<string, unknown>;
}
const objectSchema = z
  .record(z.string(), z.unknown())
  .refine((value) => value.type === "object" && validApplicationSchema(value));
export const eventTypeSchema: z.ZodType<EventType> = z.looseObject({
  name: z.string().min(1),
  description: z.string(),
  delivery: z
    .array(z.enum(["poll", "push", "webhook"]))
    .min(1)
    .refine((values) => new Set(values).size === values.length),
  inputSchema: objectSchema,
  payloadSchema: objectSchema,
});
export interface EventOccurrence {
  eventId: string;
  name: string;
  timestamp: string;
  data: Record<string, unknown>;
  cursor?: string | null | undefined;
  _meta?: Record<string, unknown> | undefined;
}
export const eventOccurrenceSchema: z.ZodType<EventOccurrence> = z.looseObject({
  eventId: z.string().min(1),
  name: z.string().min(1),
  timestamp: z.iso.datetime({ offset: true }),
  data: z.record(z.string(), z.unknown()),
  cursor: z.string().nullable().optional(),
  _meta: z.record(z.string(), z.unknown()).optional(),
});
export interface EventsProjection {
  events: EventOccurrence[];
  seen: string[];
}
/** One instance per subscription. Payload schema is compiled once; seen IDs never bleed across streams. */
export class EventDeduplicator {
  readonly #name: string;
  readonly #validate: ValidateFunction<unknown>;
  readonly #seen: Set<string>;
  readonly #maxSeen: number;
  constructor(
    name: string,
    payloadSchema: Record<string, unknown>,
    seen: readonly string[] = [],
    maxSeen = 65536,
  ) {
    if (!name || !Number.isSafeInteger(maxSeen) || maxSeen < 1 || seen.length > maxSeen)
      throw new RangeError("Invalid event subscription");
    this.#name = name;
    this.#validate = compileApplicationSchema(payloadSchema);
    this.#seen = new Set(seen);
    this.#maxSeen = maxSeen;
  }
  accept(input: readonly EventOccurrence[]): EventsProjection {
    const events: EventOccurrence[] = [];
    for (const candidate of input) {
      const result = eventOccurrenceSchema.safeParse(candidate);
      if (!result.success) continue;
      const event = result.data;
      if (
        event.name !== this.#name ||
        this.#seen.has(event.eventId) ||
        this.#validate(event.data) !== true
      )
        continue;
      if (this.#seen.size >= this.#maxSeen)
        throw new RangeError("Event deduplication capacity exceeded");
      this.#seen.add(event.eventId);
      events.push(event);
    }
    return { events, seen: [...this.#seen].sort(compareStrings) };
  }
}

export interface EventPollResult {
  resultType: "complete";
  events: EventOccurrence[];
  cursor: string | null;
  truncated: boolean;
  hasMore: boolean;
  nextPollMs: number;
}
export function eventNotification(
  negotiated: PreviewNegotiation,
  id: SubscriptionId,
  event: EventOccurrence,
): {
  jsonrpc: "2.0";
  method: "notifications/events/event";
  params: EventOccurrence & { cursor: string | null; _meta: Record<string, unknown> };
} {
  requirePreview(negotiated, "io.modelcontextprotocol/events");
  const value = eventOccurrenceSchema.parse(event);
  return {
    jsonrpc: "2.0",
    method: "notifications/events/event",
    params: {
      ...value,
      cursor: value.cursor ?? null,
      _meta: { ...value._meta, "io.modelcontextprotocol/subscriptionId": id },
    },
  };
}
