import { createHash } from "node:crypto";
import { open, realpath } from "node:fs/promises";
import { specTypeSchemas, type Tool } from "@modelcontextprotocol/server";
import { z } from "zod";
import { orderTools } from "../discovery.js";
import {
  canonicalJson,
  PROTOCOL_VERSION,
  sha256,
  sha256Digest,
  sha256DigestSchema,
  type Awaitable,
  type Sha256Digest,
} from "../types.js";

export interface BrokerTarget {
  /** Absolute path; symlinks are resolved before hashing. */
  readonly command: string;
  readonly args?: readonly string[];
  /**
   * Further files that determine the server's tools, such as the script run by
   * an interpreter or a profile file. Only `command` is hashed automatically.
   */
  readonly inputs?: readonly string[];
}
export interface ResolvedTarget {
  /** Launch this path, not the mutable path that the operator configured. */
  readonly command: string;
  readonly args: readonly string[];
  readonly binaryDigest: Sha256Digest;
  readonly cacheKey: Sha256Digest;
}

async function digestFile(path: string): Promise<{ path: string; digest: Sha256Digest }> {
  const resolved = await realpath(path);
  const file = await open(resolved, "r");
  try {
    if (!(await file.stat()).isFile()) throw new TypeError("Broker input is not a regular file");
    const hash = createHash("sha256");
    for await (const chunk of file.createReadStream({ autoClose: false }))
      hash.update(chunk as Buffer);
    return { path: resolved, digest: sha256Digest("sha256:" + hash.digest("hex")) };
  } finally {
    await file.close();
  }
}

/** Content identity of a launch configuration; paths and mtimes do not affect the key. */
export async function resolveTarget(target: BrokerTarget): Promise<ResolvedTarget> {
  if (![target.command, ...(target.inputs ?? [])].every((path) => path.startsWith("/")))
    throw new TypeError("Broker paths must be absolute");
  const binary = await digestFile(target.command);
  const inputs: Sha256Digest[] = [];
  for (const path of target.inputs ?? []) inputs.push((await digestFile(path)).digest);
  const args = [...(target.args ?? [])];
  return {
    command: binary.path,
    args,
    binaryDigest: binary.digest,
    cacheKey: sha256(
      canonicalJson({
        version: 1,
        protocolVersion: PROTOCOL_VERSION,
        binary: binary.digest,
        args,
        inputs,
      }),
    ),
  };
}

export interface DiscoverySnapshot {
  readonly protocolVersion: typeof PROTOCOL_VERSION;
  readonly binaryDigest: Sha256Digest;
  readonly catalogDigest: Sha256Digest;
  /** Ordered by name. */
  readonly tools: readonly Tool[];
}
/** Untrusted byte store. Entries are verified on every read. */
export interface DiscoveryStore {
  get(key: Sha256Digest): Awaitable<string | undefined>;
  set(key: Sha256Digest, entry: string): Awaitable<void>;
}
/** Process-local store evicting the least recently used entry. */
export class MemoryDiscoveryStore implements DiscoveryStore {
  readonly #entries = new Map<Sha256Digest, string>();
  readonly #maxEntries: number;
  constructor(maxEntries: number = 128) {
    if (!Number.isSafeInteger(maxEntries) || maxEntries < 1)
      throw new RangeError("Invalid discovery capacity");
    this.#maxEntries = maxEntries;
  }
  get(key: Sha256Digest): string | undefined {
    const entry = this.#entries.get(key);
    if (entry !== undefined) {
      this.#entries.delete(key);
      this.#entries.set(key, entry);
    }
    return entry;
  }
  set(key: Sha256Digest, entry: string): void {
    this.#entries.delete(key);
    this.#entries.set(key, entry);
    for (const oldest of this.#entries.keys()) {
      if (this.#entries.size <= this.#maxEntries) break;
      this.#entries.delete(oldest);
    }
  }
}

const entrySchema = z.strictObject({
  key: sha256DigestSchema,
  protocolVersion: z.literal(PROTOCOL_VERSION),
  binaryDigest: sha256DigestSchema,
  catalogDigest: sha256DigestSchema,
  tools: z.array(z.unknown()),
});

export interface DiscoveryCacheOptions {
  readonly store?: DiscoveryStore;
  readonly schemaBudgetBytes: number;
}

/**
 * Serves a server's static tool catalog without starting the server. Any change
 * to the executable, declared inputs, arguments or protocol version is a miss.
 */
export class DiscoveryCache {
  readonly #store: DiscoveryStore;
  readonly #budget: number;
  readonly #pending = new Map<Sha256Digest, Promise<DiscoverySnapshot>>();

  constructor(options: DiscoveryCacheOptions) {
    this.#store = options.store ?? new MemoryDiscoveryStore();
    this.#budget = options.schemaBudgetBytes;
  }

  /** `discover` runs only on a miss; concurrent misses for one key share it. */
  async load(
    target: BrokerTarget,
    discover: (resolved: ResolvedTarget) => Promise<readonly unknown[]>,
  ): Promise<DiscoverySnapshot> {
    const resolved = await resolveTarget(target);
    const cached = this.#verify(resolved, await this.#store.get(resolved.cacheKey));
    if (cached !== undefined) return cached;
    const active = this.#pending.get(resolved.cacheKey);
    if (active !== undefined) return structuredClone(await active);
    const pending = this.#discover(target, resolved, discover);
    this.#pending.set(resolved.cacheKey, pending);
    try {
      return structuredClone(await pending);
    } finally {
      this.#pending.delete(resolved.cacheKey);
    }
  }

  #tools(values: readonly unknown[]): Tool[] {
    const tools = values.map((value): Tool => {
      const parsed = specTypeSchemas.Tool["~standard"].validate(value);
      if (parsed.issues !== undefined) throw new TypeError("Invalid tool in discovery result");
      return parsed.value;
    });
    const ordered = orderTools(tools, this.#budget);
    if (!ordered.ok) throw new TypeError("Invalid discovery result: " + ordered.reason);
    return ordered.tools;
  }

  async #discover(
    target: BrokerTarget,
    resolved: ResolvedTarget,
    discover: (resolved: ResolvedTarget) => Promise<readonly unknown[]>,
  ): Promise<DiscoverySnapshot> {
    const tools = this.#tools(await discover(resolved));
    // A file replaced during discovery must not be cached under the old digest.
    if ((await resolveTarget(target)).cacheKey !== resolved.cacheKey)
      throw new Error("Broker target changed during discovery");
    const snapshot: DiscoverySnapshot = {
      protocolVersion: PROTOCOL_VERSION,
      binaryDigest: resolved.binaryDigest,
      catalogDigest: sha256(canonicalJson(tools)),
      tools,
    };
    await this.#store.set(
      resolved.cacheKey,
      canonicalJson({ key: resolved.cacheKey, ...snapshot }),
    );
    return snapshot;
  }

  /** A damaged or mismatched entry is a miss, never a catalog. */
  #verify(resolved: ResolvedTarget, entry: string | undefined): DiscoverySnapshot | undefined {
    if (entry === undefined) return undefined;
    try {
      const { key, tools: values, ...metadata } = entrySchema.parse(JSON.parse(entry));
      const tools = this.#tools(values);
      return key === resolved.cacheKey &&
        metadata.binaryDigest === resolved.binaryDigest &&
        metadata.catalogDigest === sha256(canonicalJson(tools))
        ? { ...metadata, tools }
        : undefined;
    } catch {
      return undefined;
    }
  }
}
