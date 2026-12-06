import { createHash } from "node:crypto";
import { z } from "zod";

export const PROTOCOL_VERSION = "2026-07-28" as const;
export const MCP_NAMESPACE = "io.modelcontextprotocol/" as const;

declare const brand: unique symbol;
type Brand<T, Name extends string> = T & { readonly [brand]: Name };

export type ResourceUri = Brand<string, "ResourceUri">;
export type SkillUri = Brand<string, "SkillUri">;
export type Sha256Digest = Brand<string, "Sha256Digest">;
export type ContinuationToken = Brand<string, "ContinuationToken">;
export type TaskId = Brand<string, "TaskId">;
export type SubscriptionId = Brand<string | number, "SubscriptionId">;

export type JsonPrimitive = null | boolean | number | string;
export type JsonValue = JsonPrimitive | JsonObject | JsonValue[];
export interface JsonObject {
  [key: string]: JsonValue;
}

export type CacheScope = "public" | "private";
export interface CacheHint {
  readonly ttlMs: number;
  readonly cacheScope: CacheScope;
}

export type Outcome<T extends object = Record<never, never>, Reason extends string = string> =
  | ({ ok: true } & T)
  | { ok: false; reason: Reason };

export type Awaitable<T> = T | Promise<T>;

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Reject invalid URI spelling without normalizing away path segments. */
export function isResourceUri(value: string): boolean {
  if (
    !/^[A-Za-z][A-Za-z0-9+.-]*:\S+$/u.test(value) ||
    /%(?![\da-fA-F]{2})|[<>"{}|\\^`]/u.test(value) ||
    !value.isWellFormed()
  )
    return false;
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return false;
  }
  try {
    new URL(value);
    return true;
  } catch {
    return false;
  }
}

export const resourceUriSchema: z.ZodType<ResourceUri, string> = z
  .string()
  .refine(isResourceUri, "Expected an absolute URI")
  .transform((value) => value as ResourceUri);

export const skillUriSchema: z.ZodType<SkillUri, string> = z
  .string()
  .refine(
    (value) => isResourceUri(value) && /^skill:\/\/[^/?#]+(?:\/[^/?#]+)*\/SKILL\.md$/u.test(value),
    "Expected a skill entrypoint URI",
  )
  .transform((value) => value as SkillUri);

export const sha256DigestSchema: z.ZodType<Sha256Digest, string> = z
  .string()
  .regex(/^sha256:[0-9a-f]{64}$/u)
  .transform((value) => value as Sha256Digest);

export const continuationTokenSchema: z.ZodType<ContinuationToken, string> = z
  .string()
  .min(1)
  .transform((value) => value as ContinuationToken);

export const taskIdSchema: z.ZodType<TaskId, string> = z
  .string()
  .min(1)
  .transform((value) => value as TaskId);

export const subscriptionIdSchema: z.ZodType<SubscriptionId, string | number> = z
  .union([z.string().min(1), z.number().int().safe()])
  .transform((value) => value as SubscriptionId);

export const cacheHintSchema: z.ZodType<CacheHint> = z.object({
  ttlMs: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER),
  cacheScope: z.enum(["public", "private"]),
});

export function resourceUri(value: string): ResourceUri {
  return resourceUriSchema.parse(value);
}
export function skillUri(value: string): SkillUri {
  return skillUriSchema.parse(value);
}
export function sha256Digest(value: string): Sha256Digest {
  return sha256DigestSchema.parse(value);
}
export function continuationToken(value: string): ContinuationToken {
  return continuationTokenSchema.parse(value);
}
export function taskId(value: string): TaskId {
  return taskIdSchema.parse(value);
}
export function subscriptionId(value: string | number): SubscriptionId {
  return subscriptionIdSchema.parse(value);
}

export function sha256(bytes: Uint8Array | string): Sha256Digest {
  return sha256Digest("sha256:" + createHash("sha256").update(bytes).digest("hex"));
}

export function compareStrings(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

export function utf8Length(value: string): number {
  return Buffer.byteLength(value, "utf8");
}

/**
 * Compact deterministic JSON. Rejects non-JSON data instead of dropping it.
 * On the restricted shared fixture domain this is blitz-conformance-json-v1.
 */
export function canonicalJson(value: unknown): string {
  const active = new Set<object>();
  const encode = (node: unknown): string => {
    if (node === null || typeof node === "boolean") return JSON.stringify(node);
    if (typeof node === "number" && Number.isFinite(node)) return JSON.stringify(node);
    if (typeof node === "string" && node.isWellFormed()) return JSON.stringify(node);
    if (typeof node !== "object" || node === null || active.has(node))
      throw new TypeError("Expected acyclic JSON data");
    active.add(node);
    try {
      if (Array.isArray(node)) {
        const items: string[] = [];
        for (let i = 0; i < node.length; i++) {
          if (!Object.hasOwn(node, i)) throw new TypeError("Sparse JSON array");
          items.push(encode(node[i]));
        }
        return "[" + items.join(",") + "]";
      }
      const prototype: unknown = Object.getPrototypeOf(node);
      if (prototype !== Object.prototype && prototype !== null)
        throw new TypeError("Expected a JSON object");
      const record = node as Record<string, unknown>;
      return (
        "{" +
        Object.keys(record)
          .sort(compareStrings)
          .map((key) => encode(key) + ":" + encode(record[key]))
          .join(",") +
        "}"
      );
    } finally {
      active.delete(node);
    }
  };
  return encode(value);
}
