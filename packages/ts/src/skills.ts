import { parseDocument } from "yaml";
import { z } from "zod";
import {
  SkillsExtension,
  memorySkillFiles,
  type SkillFiles,
  type SkillSource,
} from "@modelcontextprotocol/server/ext/skills";
import { nodeSkillFiles } from "@modelcontextprotocol/server/ext/skills/node";
import { SkillsClient, SkillVerificationError } from "@modelcontextprotocol/client/ext/skills";
import type { Client } from "@modelcontextprotocol/client";
import {
  ProtocolError,
  type McpServer,
  type ServerContext,
  type Resource,
} from "@modelcontextprotocol/server";
import {
  clientHasExtension,
  contentBytes,
  encodePath,
  safeRelative,
  strictUtf8,
  type FileContents,
} from "./internal/data.js";
import {
  cacheHintSchema,
  canonicalJson,
  compareStrings,
  isRecord,
  resourceUriSchema,
  resourceUri,
  sha256,
  sha256DigestSchema,
  skillUri,
  skillUriSchema,
  type Awaitable,
  type CacheHint,
  type Outcome,
  type ResourceUri,
  type Sha256Digest,
  type SkillUri,
} from "./types.js";

export const SKILLS_EXTENSION = "io.modelcontextprotocol/skills" as const;
export const MAX_SKILL_FILES = 512 as const;
export const MAX_SKILL_BYTES = 16777216 as const;
export { memorySkillFiles, nodeSkillFiles };
export type { SkillFiles };

export interface Frontmatter extends Record<string, unknown> {
  name: string;
  description: string;
  license?: string | undefined;
  compatibility?: string | undefined;
  metadata?: Record<string, string> | undefined;
  "allowed-tools"?: string | undefined;
}
export const frontmatterSchema: z.ZodType<Frontmatter> = z.looseObject({
  name: z
    .string()
    .min(1)
    .max(64)
    .regex(/^[a-z0-9]+(?:-[a-z0-9]+)*$/u),
  description: z.string().min(1).max(1024),
  license: z.string().optional(),
  compatibility: z.string().max(500).optional(),
  metadata: z.record(z.string(), z.string()).optional(),
  "allowed-tools": z.string().optional(),
});

export interface SkillResource extends Record<string, unknown> {
  uri: ResourceUri;
  digest: Sha256Digest;
  size: number;
}
export interface Skill extends Record<string, unknown> {
  uri: SkillUri;
  frontmatter: Frontmatter;
  resources: SkillResource[] | "dynamic";
  _meta?: Record<string, unknown> | undefined;
}
const fileUriSchema = resourceUriSchema.refine((value) =>
  /^skill:\/\/[^/?#]+(?:\/[^/?#]+)*$/u.test(value),
);
export const skillSchema: z.ZodType<Skill> = z.looseObject({
  uri: skillUriSchema,
  frontmatter: frontmatterSchema,
  resources: z.union([
    z.literal("dynamic"),
    z
      .array(
        z.looseObject({
          uri: fileUriSchema,
          size: z.number().int().nonnegative().max(MAX_SKILL_BYTES),
          digest: sha256DigestSchema,
        }),
      )
      .min(1)
      .max(MAX_SKILL_FILES),
  ]),
  _meta: z.record(z.string(), z.unknown()).optional(),
});

function parseYaml(yaml: string): Record<string, unknown> {
  const doc = parseDocument(yaml, { version: "1.2", uniqueKeys: true });
  if (doc.errors.length || doc.warnings.length) throw new TypeError("Invalid YAML frontmatter");
  const decoded: unknown = doc.toJS({ mapAsMap: true, maxAliasCount: 0 });
  const convert = (value: unknown): unknown => {
    if (value instanceof Map) {
      const entries: [string, unknown][] = [];
      for (const [key, item] of value) {
        if (typeof key !== "string") throw new TypeError("Frontmatter key must be a string");
        entries.push([key, convert(item)]);
      }
      return Object.fromEntries(entries);
    }
    if (Array.isArray(value)) return value.map(convert);
    return value;
  };
  const result = convert(decoded);
  if (!isRecord(result)) throw new TypeError("Frontmatter must be an object");
  canonicalJson(result); // refuse YAML-only values, cyclic and non-finite data
  return result;
}

export function parseFrontmatter(raw: string | Uint8Array, directory: string): Frontmatter {
  const text = typeof raw === "string" ? raw : strictUtf8(raw);
  const lines = text.split(/\r\n|\n|\r/u);
  const end = lines.indexOf("---", 1);
  if (lines[0] !== "---" || end < 0) throw new TypeError("Missing frontmatter");
  const result = frontmatterSchema.parse(parseYaml(lines.slice(1, end).join("\n")));
  if (result.name !== directory) throw new TypeError("Frontmatter name must match its directory");
  return result;
}

type SkillFile = FileContents | Uint8Array;
function rawBytes(file: SkillFile): Uint8Array {
  return file instanceof Uint8Array ? file : contentBytes(file);
}
function rootOf(uri: SkillUri): string {
  return uri.slice(0, -"/SKILL.md".length);
}
function relativeKey(path: string): string | null {
  try {
    const segments = path.split("/").map(decodeURIComponent);
    if (
      segments.some(
        (segment) =>
          segment.includes("/") || !safeRelative(segment) || /%(?:2e|2f|5c|00)/iu.test(segment),
      )
    )
      return null;
    return segments.join("/");
  } catch {
    return null;
  }
}
function relativeUriKey(root: string, candidate: string): string | null {
  if (!candidate.startsWith(root + "/")) return null;
  const tail = candidate.slice(root.length + 1);
  return /[?#]/u.test(tail) ? null : relativeKey(tail);
}
function validRelativeUri(root: string, candidate: string): boolean {
  return relativeUriKey(root, candidate) !== null;
}
function parseSkill(value: unknown): Skill {
  const entry = skillSchema.parse(value);
  const root = rootOf(entry.uri);
  const relativeRoot = relativeKey(root.slice("skill://".length));
  if (relativeRoot === null || relativeRoot.split("/").at(-1) !== entry.frontmatter.name)
    throw new TypeError("Invalid skill URI");
  canonicalJson(entry.frontmatter);
  if (entry.resources !== "dynamic") {
    const uris = new Set<string>();
    let hasEntrypoint = false;
    let bytes = 0;
    for (const file of entry.resources) {
      const key = relativeUriKey(root, file.uri);
      if (key === null || uris.has(key)) throw new TypeError("Invalid skill manifest");
      uris.add(key);
      if (String(file.uri) === entry.uri) hasEntrypoint = true;
      bytes += file.size;
    }
    if (!hasEntrypoint || bytes > MAX_SKILL_BYTES)
      throw new TypeError("Incomplete or oversized manifest");
  }
  return entry;
}
export function validSkill(value: unknown): value is Skill {
  try {
    parseSkill(value);
    return true;
  } catch {
    return false;
  }
}
export function buildSkillManifest(
  skillPath: string,
  files: Readonly<Record<string, SkillFile>>,
): Skill {
  if (
    !safeRelative(skillPath) ||
    !Object.hasOwn(files, "SKILL.md") ||
    Object.keys(files).length > MAX_SKILL_FILES
  )
    throw new TypeError("Invalid skill file collection");
  const entrypoint = files["SKILL.md"];
  if (entrypoint === undefined) throw new TypeError("Missing entrypoint");
  const root = "skill://" + encodePath(skillPath);
  const frontmatter = parseFrontmatter(rawBytes(entrypoint), skillPath.split("/").at(-1) ?? "");
  let bytes = 0;
  const resources: SkillResource[] = [];
  for (const [path, file] of Object.entries(files)) {
    const raw = rawBytes(file);
    bytes += raw.byteLength;
    if (bytes > MAX_SKILL_BYTES) throw new RangeError("Skill byte limit exceeded");
    resources.push({
      uri: resourceUri(root + "/" + encodePath(path)),
      size: raw.byteLength,
      digest: sha256(raw),
    });
  }
  resources.sort((a, b) => compareStrings(a.uri, b.uri));
  return parseSkill({ uri: skillUri(root + "/SKILL.md"), frontmatter, resources });
}

export type SkillVerificationReason =
  | "invalid_manifest"
  | "not_content_bound"
  | "unlisted_file"
  | "digest_mismatch"
  | "frontmatter_mismatch"
  | "invalid_contents";
export function verifySkillFile(
  entry: unknown,
  uri: string,
  contents: SkillFile,
): Outcome<Record<never, never>, SkillVerificationReason> {
  if (!validSkill(entry)) return { ok: false, reason: "invalid_manifest" };
  if (entry.resources === "dynamic") return { ok: false, reason: "not_content_bound" };
  const listed = entry.resources.find((file) => file.uri === uri);
  if (!listed) return { ok: false, reason: "unlisted_file" };
  try {
    const raw = rawBytes(contents);
    if (listed.size !== raw.byteLength || listed.digest !== sha256(raw))
      return { ok: false, reason: "digest_mismatch" };
    if (uri === entry.uri) {
      const frontmatter = parseFrontmatter(raw, entry.frontmatter.name);
      if (canonicalJson(frontmatter) !== canonicalJson(entry.frontmatter))
        return { ok: false, reason: "frontmatter_mismatch" };
    }
  } catch {
    return { ok: false, reason: "invalid_contents" };
  }
  return { ok: true };
}

/** Approval is content-bound and origin-bound. A dynamic skill never inherits approval. */
export function skillApprovalDigest(entry: Skill): Sha256Digest | null {
  if (!validSkill(entry) || entry.resources === "dynamic") return null;
  return sha256(
    canonicalJson({
      uri: entry.uri,
      frontmatter: entry.frontmatter,
      resources: [...entry.resources].sort((a, b) => compareStrings(a.uri, b.uri)),
    }),
  );
}
export function approvalValid(
  approved: Skill,
  current: Skill,
  approvedOrigin: string,
  currentOrigin: string,
): boolean {
  const digest = skillApprovalDigest(approved);
  return (
    digest !== null &&
    approvedOrigin !== "" &&
    approvedOrigin === currentOrigin &&
    digest === skillApprovalDigest(current)
  );
}

export interface CatalogEntry {
  skill: Skill;
  principals?: readonly string[];
}
export interface CatalogQuery {
  principal: string;
  tenantFiltered: boolean;
  ttlMs: number;
}
export interface ListSkillResult extends CacheHint {
  resultType: "complete";
  skills: Skill[];
}
export interface GetSkillResult extends CacheHint {
  resultType: "complete";
  skill: Skill;
}
export function listSkills(entries: readonly CatalogEntry[], query: CatalogQuery): ListSkillResult {
  const hint = cacheHintSchema.parse({
    ttlMs: query.ttlMs,
    cacheScope:
      query.tenantFiltered || entries.some((entry) => entry.principals !== undefined)
        ? "private"
        : "public",
  });
  const seen = new Set<SkillUri>();
  for (const { skill } of entries) {
    if (!validSkill(skill) || seen.has(skill.uri))
      throw new TypeError("Invalid or duplicate skill entry");
    seen.add(skill.uri);
  }
  const skills = entries
    .filter((entry) => entry.principals === undefined || entry.principals.includes(query.principal))
    .map((entry) => entry.skill)
    .sort((a, b) => compareStrings(a.uri, b.uri));
  return { resultType: "complete", ...hint, skills };
}
export function getSkill(
  entries: readonly CatalogEntry[],
  uri: string,
  query: CatalogQuery,
): GetSkillResult | Outcome<Record<never, never>, "not_found"> {
  const { skills, ...hint } = listSkills(entries, query);
  const selected = skills.find((entry) => entry.uri === uri);
  return selected ? { ...hint, skill: selected } : { ok: false, reason: "not_found" };
}
export interface DirectoryResult extends CacheHint {
  resultType: "complete";
  resources: Resource[];
}
export function directoryChildren(
  uri: string,
  mimeType: string,
  directoryRead: boolean,
  resources: readonly Resource[],
  hint: CacheHint,
): DirectoryResult | Outcome<Record<never, never>, "unsupported" | "not_directory"> {
  if (!directoryRead) return { ok: false, reason: "unsupported" };
  if (mimeType !== "inode/directory") return { ok: false, reason: "not_directory" };
  const prefix = uri.replace(/\/+$/u, "") + "/";
  return {
    resultType: "complete",
    ...cacheHintSchema.parse(hint),
    resources: resources
      .filter(
        (resource) =>
          resource.uri.startsWith(prefix) &&
          resource.uri.length > prefix.length &&
          !resource.uri.slice(prefix.length).includes("/"),
      )
      .sort((a, b) => compareStrings(a.uri, b.uri)),
  };
}

export interface ProviderFile {
  contents: SkillFile;
  mimeType?: string;
}
export interface SkillProvider {
  list(context: ServerContext): Awaitable<readonly Skill[]>;
  read(uri: ResourceUri, context: ServerContext): Awaitable<ProviderFile | undefined>;
}

/** Immutable static provider; bytes are snapshotted so published manifests cannot drift. */
export class MemorySkillProvider implements SkillProvider {
  readonly #entries: Skill[];
  readonly #files = new Map<string, Uint8Array>();
  constructor(skills: Readonly<Record<string, Readonly<Record<string, SkillFile>>>>) {
    this.#entries = Object.entries(skills)
      .map(([path, files]) => {
        const snapshot = Object.fromEntries(
          Object.entries(files).map(([name, file]) => [name, Uint8Array.from(rawBytes(file))]),
        );
        const entry = buildSkillManifest(path, snapshot);
        for (const [name, bytes] of Object.entries(snapshot)) {
          const uri = "skill://" + encodePath(path) + "/" + encodePath(name);
          const previous = this.#files.get(uri);
          if (previous !== undefined && sha256(previous) !== sha256(bytes))
            throw new TypeError("Conflicting skill file");
          this.#files.set(uri, bytes);
        }
        return entry;
      })
      .sort((a, b) => compareStrings(a.uri, b.uri));
  }
  list(_context: ServerContext): readonly Skill[] {
    return structuredClone(this.#entries);
  }
  read(uri: ResourceUri, _context: ServerContext): ProviderFile | undefined {
    const bytes = this.#files.get(uri);
    if (!bytes) return undefined;
    if (uri.endsWith(".md"))
      return { contents: { text: strictUtf8(bytes) }, mimeType: "text/markdown" };
    return { contents: Uint8Array.from(bytes), mimeType: "application/octet-stream" };
  }
}

/** Load any embedded filesystem implementing the official SDK's SkillFiles adapter. */
export async function loadSkillProvider(files: SkillFiles): Promise<MemorySkillProvider> {
  const all = new Map<string, Uint8Array>();
  const walk = async (dir: string): Promise<void> => {
    for (const item of await files.list(dir)) {
      if (!safeRelative(item.name) || item.name.includes("/"))
        throw new TypeError("Invalid filesystem entry");
      const path = dir ? dir + "/" + item.name : item.name;
      if (item.kind === "directory") await walk(path);
      else if (item.kind === "file") all.set(path, Uint8Array.from(await files.read(path)));
      else throw new TypeError("Unsupported filesystem entry");
    }
  };
  await walk("");
  const skills: Record<string, Record<string, Uint8Array>> = Object.create(null) as Record<
    string,
    Record<string, Uint8Array>
  >;
  for (const path of all.keys()) {
    if (!path.endsWith("/SKILL.md")) continue;
    const root = path.slice(0, -"/SKILL.md".length);
    skills[root] = Object.fromEntries(
      [...all]
        .filter(([file]) => file.startsWith(root + "/"))
        .map(([file, bytes]) => [file.slice(root.length + 1), bytes]),
    );
  }
  return new MemorySkillProvider(skills);
}
/** Directory input must be a trusted local collection, not a mutable untrusted mount. */
export function loadDirectorySkills(root: string): Promise<MemorySkillProvider> {
  return loadSkillProvider(nodeSkillFiles(root));
}

export interface SkillsOptions {
  providers: readonly SkillProvider[];
  cacheHint?: CacheHint;
  filter?: (entry: Skill, context: ServerContext) => Awaitable<boolean>;
  directoryRead?: boolean;
}
interface ProvidedEntry {
  skill: Skill;
  provider: SkillProvider;
  allowed: boolean;
  visible: boolean;
}

function owns(entry: Skill, uri: string): boolean {
  return entry.resources === "dynamic"
    ? validRelativeUri(rootOf(entry.uri), uri)
    : entry.resources.some((file) => file.uri === uri);
}

/**
 * Compose providers on the official SDK Skills extension. Access filters
 * are reapplied on every list/get/read/directory call. Filtering forces
 * private cache hints for the whole extension, including file bodies.
 */
export function attachSkills(server: McpServer, options: SkillsOptions): void {
  const hint = cacheHintSchema.parse({
    ttlMs: options.cacheHint?.ttlMs ?? 0,
    cacheScope: options.filter ? "private" : (options.cacheHint?.cacheScope ?? "private"),
  });
  const collect = async (context: ServerContext): Promise<ProvidedEntry[]> => {
    const entries: ProvidedEntry[] = [];
    const seen = new Set<string>();
    for (const provider of options.providers) {
      for (const supplied of await provider.list(context)) {
        const skill = parseSkill(supplied);
        if (seen.has(skill.uri)) throw new TypeError("Duplicate skill URI");
        seen.add(skill.uri);
        const allowed = options.filter ? await options.filter(skill, context) : true;
        entries.push({ skill, provider, allowed, visible: allowed });
      }
    }
    // A parent manifest includes its nested skills. Never expose a parent
    // entry that would disclose a filtered child's file manifest.
    for (const entry of entries) {
      if (
        entries.some(
          (other) =>
            !other.allowed &&
            (other.skill.uri.startsWith(rootOf(entry.skill.uri) + "/") ||
              entry.skill.uri.startsWith(rootOf(other.skill.uri) + "/")),
        )
      ) {
        entry.visible = false;
      }
    }
    return entries.sort((a, b) => compareStrings(a.skill.uri, b.skill.uri));
  };
  const requireExtension = (context: ServerContext): void => {
    if (!clientHasExtension(context, SKILLS_EXTENSION))
      throw new ProtocolError(-32602, "Skills extension required");
  };
  const source: SkillSource = {
    async list(_params, context) {
      requireExtension(context);
      return {
        skills: (await collect(context))
          .filter((entry) => entry.visible)
          .map((entry) => entry.skill),
      };
    },
    async get(uri, context) {
      requireExtension(context);
      return (await collect(context)).find((entry) => entry.visible && entry.skill.uri === uri)
        ?.skill;
    },
    async read(uri, context) {
      const entries = (await collect(context)).filter((entry) => owns(entry.skill, uri));
      if (!entries.length || entries.some((entry) => !entry.visible)) return undefined;
      const owner = [...entries].sort((a, b) => b.skill.uri.length - a.skill.uri.length)[0];
      if (owner === undefined) return undefined;
      const file = await owner.provider.read(resourceUri(uri), context);
      if (file === undefined) return undefined;
      const raw = rawBytes(file.contents);
      if (raw.byteLength > MAX_SKILL_BYTES) return undefined;
      if (owner.skill.resources !== "dynamic" && !verifySkillFile(owner.skill, uri, raw).ok)
        return undefined;
      if (owner.skill.resources === "dynamic" && uri === owner.skill.uri) {
        try {
          const frontmatter = parseFrontmatter(raw, owner.skill.frontmatter.name);
          if (canonicalJson(frontmatter) !== canonicalJson(owner.skill.frontmatter))
            return undefined;
        } catch {
          return undefined;
        }
      }
      const metadata = file.mimeType !== undefined ? { mimeType: file.mimeType } : {};
      return uri === owner.skill.uri ||
        ("text" in file.contents && typeof file.contents.text === "string")
        ? { ...metadata, text: strictUtf8(raw) }
        : { ...metadata, bytes: raw };
    },
  };
  if (options.directoryRead) {
    source.readDirectory = async (uri, _params, context) => {
      requireExtension(context);
      const prefix = uri.replace(/\/+$/u, "") + "/";
      const resources = new Map<string, Resource>();
      let found = false;
      for (const { skill, visible } of await collect(context)) {
        if (!visible || skill.resources === "dynamic") continue;
        for (const file of skill.resources) {
          if (!file.uri.startsWith(prefix)) continue;
          found = true;
          const relative = file.uri.slice(prefix.length);
          const name = relative.split("/")[0];
          if (!name) continue;
          const child = prefix + name;
          resources.set(
            child,
            relative.includes("/")
              ? { uri: child, name, mimeType: "inode/directory" }
              : {
                  uri: child,
                  name,
                  size: file.size,
                  mimeType: name.endsWith(".md") ? "text/markdown" : "application/octet-stream",
                },
          );
        }
      }
      return found
        ? { resources: [...resources.values()].sort((a, b) => compareStrings(a.uri, b.uri)) }
        : undefined;
    };
  }
  new SkillsExtension({ source, cacheHint: hint, strict: true, onWarning: () => {} }).attach(
    server,
  );
}
export interface VerifiedSkillsOptions {
  onInvalidation?: (uri: SkillUri, reason: SkillVerificationReason) => Awaitable<void>;
}
export interface VerifiedSkillFile {
  uri: ResourceUri;
  bytes: Uint8Array;
  verified: true;
  text?: string;
  mimeType?: string;
}
/** Client-side lazy loader for static, content-bound skills. */
export class VerifiedSkills {
  readonly #client: SkillsClient;
  readonly #onInvalidation: VerifiedSkillsOptions["onInvalidation"];
  constructor(client: Client, options: VerifiedSkillsOptions = {}) {
    this.#client = new SkillsClient(client, { parseFrontmatter: parseYaml });
    this.#onInvalidation = options.onInvalidation;
  }
  get supported(): boolean {
    return this.#client.supported;
  }
  get directoryRead(): boolean {
    return this.#client.directoryRead;
  }
  async list(): Promise<Skill[]> {
    return (await this.#client.list()).skills.map(parseSkill);
  }
  async get(uri: SkillUri): Promise<Skill> {
    return parseSkill((await this.#client.get(uri)).skill);
  }
  async readDirectory(uri: ResourceUri): Promise<Resource[]> {
    return (await this.#client.readDirectory(uri)).resources;
  }
  async read(entry: Skill, uri: ResourceUri = resourceUri(entry.uri)): Promise<VerifiedSkillFile> {
    const reject = async (reason: SkillVerificationReason): Promise<never> => {
      await this.#onInvalidation?.(entry.uri, reason);
      throw new Error(reason);
    };
    if (!validSkill(entry)) return reject("invalid_manifest");
    if (entry.resources === "dynamic") return reject("not_content_bound");
    if (!entry.resources.some((file) => file.uri === uri)) return reject("unlisted_file");
    let file;
    try {
      file = await this.#client.read(entry, uri);
    } catch (error) {
      if (error instanceof SkillVerificationError) {
        return reject(
          error.reason === "frontmatter"
            ? "frontmatter_mismatch"
            : error.reason === "unlisted"
              ? "unlisted_file"
              : "digest_mismatch",
        );
      }
      throw error;
    }
    const result = verifySkillFile(entry, uri, file.bytes);
    if (!result.ok || !file.verified)
      return reject(result.ok ? "not_content_bound" : result.reason);
    return {
      uri,
      bytes: file.bytes,
      verified: true,
      ...(file.text !== undefined ? { text: file.text } : {}),
      ...(file.mimeType !== undefined ? { mimeType: file.mimeType } : {}),
    };
  }
  async checkApproval(
    approved: Skill,
    current: Skill,
    approvedOrigin: string,
    origin: string,
  ): Promise<boolean> {
    const valid = approvalValid(approved, current, approvedOrigin, origin);
    if (!valid) await this.#onInvalidation?.(current.uri, "digest_mismatch");
    return valid;
  }
}
