import { createHash } from "node:crypto";
import { z } from "zod";
import { isResourceUri } from "../types.js";

/** Bounded reasons for construction-time security failures. */
export type SecurityErrorReason =
  | "invalid_policy"
  | "invalid_metadata"
  | "invalid_resource"
  | "invalid_token_exchange"
  | "invalid_dpop"
  | "invalid_lockfile";

/**
 * Thrown when a caller supplies an invalid security configuration. The
 * message is fixed text and never includes tokens, credentials or arguments.
 */
export class SecurityError extends Error {
  readonly reason: SecurityErrorReason;
  constructor(reason: SecurityErrorReason) {
    super("Security check failed: " + reason);
    this.name = "SecurityError";
    this.reason = reason;
  }
}

/** Absolute `https://` URI without whitespace (format `uri` + HTTPS pattern). */
export function isHttpsUri(value: unknown): value is string {
  return typeof value === "string" && /^https:\/\/[^\s]+$/u.test(value) && isResourceUri(value);
}

export const httpsUriSchema: z.ZodType<string> = z.string().refine(isHttpsUri);

export function uniqueItems(values: readonly unknown[]): boolean {
  return new Set(values).size === values.length;
}

export function base64UrlSha256(value: string): string {
  return createHash("sha256").update(value, "utf8").digest("base64url");
}

/** True when the string contains a C0/C1 control character, quote or backslash. */
export function hasHeaderUnsafeCharacter(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f) || code === 0x22 || code === 0x5c)
      return true;
  }
  return false;
}
