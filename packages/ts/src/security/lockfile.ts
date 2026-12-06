import { z } from "zod";
import {
  canonicalJson,
  compareStrings,
  sha256,
  sha256DigestSchema,
  type Outcome,
  type Sha256Digest,
} from "../types.js";

export const TOOLS_LIST_PIN = "tools/list" as const;
export const SERVER_CARD_PIN = "server-card" as const;
export const SKILLS_MANIFEST_PIN = "skills/manifest" as const;

/** Local SHA-256 pins of trusted snapshots (tool list, server card, skill manifest, ...). */
export interface Lockfile {
  version: 1;
  pins: Record<string, Sha256Digest>;
}
export const lockfileSchema: z.ZodType<Lockfile> = z.strictObject({
  version: z.literal(1),
  pins: z.record(z.string(), sha256DigestSchema),
});

export type LockfileVerification =
  | { ok: true }
  | { ok: false; reason: "invalid_lockfile" }
  | { ok: false; reason: "digest_mismatch"; changed: string[] };

/** Validate decoded lockfile data. */
export function validateLockfile(
  value: unknown,
): Outcome<{ lockfile: Lockfile }, "invalid_lockfile"> {
  if (!lockfileSchema.safeParse(value).success) return { ok: false, reason: "invalid_lockfile" };
  // Rebuild from own entries so that keys such as "__proto__" stay ordinary data.
  const pins = (value as { pins: Record<string, string> }).pins;
  return {
    ok: true,
    lockfile: {
      version: 1,
      pins: Object.fromEntries(
        Object.keys(pins)
          .sort(compareStrings)
          .map((key) => [key, pins[key] as Sha256Digest]),
      ),
    },
  };
}

/** Parse lockfile JSON text. */
export function parseLockfile(text: string): Outcome<{ lockfile: Lockfile }, "invalid_lockfile"> {
  let value: unknown;
  try {
    value = JSON.parse(text) as unknown;
  } catch {
    return { ok: false, reason: "invalid_lockfile" };
  }
  return validateLockfile(value);
}

/** Deterministic lockfile text (blitz-conformance-json-v1). */
export function serializeLockfile(lockfile: Lockfile): string {
  const checked = validateLockfile(lockfile);
  if (!checked.ok) throw new TypeError("Invalid lockfile");
  return canonicalJson(checked.lockfile);
}

/** `sha256:` + hex SHA-256 of the canonical JSON bytes. Throws for non-JSON data. */
export function snapshotDigest(value: unknown): Sha256Digest {
  return sha256(canonicalJson(value));
}

function digestOrUndefined(value: unknown): Sha256Digest | undefined {
  try {
    return snapshotDigest(value);
  } catch {
    return undefined;
  }
}

/** Pin every snapshot. Throws if a snapshot is not JSON data. */
export function createLockfile(snapshots: Readonly<Record<string, unknown>>): Lockfile {
  return {
    version: 1,
    pins: Object.fromEntries(
      Object.keys(snapshots)
        .sort(compareStrings)
        .map((key) => [key, snapshotDigest(snapshots[key])]),
    ),
  };
}

/**
 * Compare all snapshots with the pins. Missing, extra and different pins are
 * reported in `changed` (sorted); a pin is never silently refreshed.
 */
export function verifyLockfile(
  lockfile: unknown,
  snapshots: Readonly<Record<string, unknown>>,
): LockfileVerification {
  const checked = validateLockfile(lockfile);
  if (!checked.ok) return checked;
  const pins = new Map(Object.entries(checked.lockfile.pins));
  const actual = new Map<string, Sha256Digest | undefined>(
    Object.keys(snapshots).map((key) => [key, digestOrUndefined(snapshots[key])]),
  );
  const changed = [...new Set([...pins.keys(), ...actual.keys()])]
    .filter((key) => {
      const pin = pins.get(key);
      const digest = actual.get(key);
      return pin === undefined || digest === undefined || pin !== digest;
    })
    .sort(compareStrings);
  return changed.length === 0 ? { ok: true } : { ok: false, reason: "digest_mismatch", changed };
}

/** Incremental check of one snapshot; a missing pin is a mismatch. */
export function verifySnapshot(
  lockfile: unknown,
  key: string,
  snapshot: unknown,
): Outcome<Record<never, never>, "invalid_lockfile" | "digest_mismatch"> {
  const checked = validateLockfile(lockfile);
  if (!checked.ok) return checked;
  const pin = Object.hasOwn(checked.lockfile.pins, key) ? checked.lockfile.pins[key] : undefined;
  const digest = digestOrUndefined(snapshot);
  return pin !== undefined && digest !== undefined && pin === digest
    ? { ok: true }
    : { ok: false, reason: "digest_mismatch" };
}
