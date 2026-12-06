import { randomUUID } from "node:crypto";
import uriTemplates from "uri-templates";
import { parse as parseTemplate } from "uri-template";
import { intersectSubscriptions, listFilters } from "./internal/subscriptions.js";
import {
  ResourceTemplate,
  UriTemplate as SdkUriTemplate,
  ResourceNotFoundError,
  type McpServer,
  type ServerContext,
  type Variables,
  type ResourceMetadata,
  type RegisteredResource,
  type RegisteredResourceTemplate,
  type CallToolResult,
  type ReadResourceResult,
  type SubscriptionFilter,
  type JSONRPCNotification,
} from "@modelcontextprotocol/server";
import { contentBytes, safeRelative, strictUtf8, type FileContents } from "./internal/data.js";
import {
  canonicalJson,
  cacheHintSchema,
  isRecord,
  isResourceUri,
  resourceUri,
  subscriptionId,
  utf8Length,
  type Awaitable,
  type CacheHint,
  type Outcome,
  type ResourceUri,
  type SubscriptionId,
} from "./types.js";

export type { FileContents };
export { ResourceTemplate };
export type { ReadResourceResult, ResourceMetadata, SubscriptionFilter };

/** RFC 6570 expression operators and varspec modifiers are not parameter names. */
type Operator = "+" | "#" | "." | "/" | ";" | "?" | "&";
type WithoutOperator<S extends string> = S extends `${Operator}${infer Rest}` ? Rest : S;
type VariableName<S extends string> = S extends `${infer Name}*`
  ? Name
  : S extends `${infer Name}:${number}`
    ? Name
    : S;
type ExpressionNames<S extends string> = S extends `${infer Head},${infer Tail}`
  ? VariableName<Head> | ExpressionNames<Tail>
  : VariableName<S>;
export type TemplateParameterNames<T extends string> = string extends T
  ? string
  : T extends `${string}{${infer Expr}}${infer Rest}`
    ? ExpressionNames<WithoutOperator<Expr>> | TemplateParameterNames<Rest>
    : never;

type TemplateScalar = string | number | boolean;
export type TemplateValue =
  | TemplateScalar
  | readonly TemplateScalar[]
  | Readonly<Record<string, TemplateScalar>>;
export type TemplateParameters<T extends string> = {
  [K in TemplateParameterNames<T>]?: TemplateValue | undefined;
};
export type MatchedTemplateParameters<T extends string> = {
  [K in TemplateParameterNames<T>]?: string | string[] | Record<string, string> | undefined;
};

// De-substitution is not specified by RFC 6570 and may be ambiguous.
// The matcher is kept behind a boundary that checks keys, parsed data and
// a round-trip to the exact URI. The RFC parser checks the template grammar.
interface Rfc6570Matcher {
  fromUri(uri: string, options: { strict: boolean }): unknown;
  varNames: string[];
}
const reservedKeys = new Set([...Object.getOwnPropertyNames(Object.prototype), "prototype"]);
const safeKey = (key: string): boolean => !reservedKeys.has(key);
type TemplateAst = ReturnType<typeof parseTemplate>["ast"];
function parseRfc6570(template: string): TemplateAst {
  if (template.length > 8192) throw new RangeError("URI template too large");
  const ast = parseTemplate(template).ast;
  for (const part of ast.parts) {
    if (part.type !== "expression") continue;
    for (const variable of part.variables) {
      if (!safeKey(decodeURIComponent(variable.name)) || typeof variable.extension === "string") {
        throw new TypeError("Unsupported URI template variable");
      }
    }
  }
  return ast;
}
function escapeValue(value: TemplateScalar, allowReserved: boolean): string {
  if (typeof value === "number" && !Number.isFinite(value))
    throw new TypeError("Invalid URI template number");
  const str = String(value);
  if (!str.isWellFormed()) throw new TypeError("Invalid URI template text");
  // Preserve percent triplets only in reserved expansions; simple
  // expressions encode every non-unreserved character.
  const allowed = allowReserved ? /^[A-Za-z0-9_.~:/?#[\]@!$&'()*+,;=-]$/u : /^[A-Za-z0-9_.~-]$/u;
  return str.replace(/%[0-9a-fA-F]{2}|./gsu, (character) => {
    if (allowed.test(character) || (allowReserved && /^%[0-9a-fA-F]{2}$/u.test(character)))
      return character;
    return encodeURIComponent(character).replace(
      /[!'()*]/gu,
      (char) => "%" + char.charCodeAt(0).toString(16).toUpperCase(),
    );
  });
}
function expandRfc6570(
  ast: TemplateAst,
  parameters: Record<string, TemplateValue | undefined>,
): string {
  return ast.parts
    .map((part) => {
      if (part.type === "literal") return part.value;
      const op = part.operator;
      const named = op === "?" || op === "&" || op === ";";
      const separator =
        op === "?" || op === "&" ? "&" : op === "." || op === "/" || op === ";" ? op : ",";
      const prefix = op === "+" || op === "" ? "" : op;
      const encode = (value: TemplateScalar): string =>
        escapeValue(value, op === "+" || op === "#");
      const pair = (name: string, value: string): string =>
        value || op !== ";" ? name + "=" + value : name;
      const rendered: string[] = [];
      for (const variable of part.variables) {
        const name = variable.name;
        if (!Object.hasOwn(parameters, name)) continue;
        const value = parameters[name];
        if (value === undefined) continue;
        const explode = variable.modifier?.type === "explode";
        const prefixLength =
          variable.modifier?.type === "substr" ? variable.modifier.length : undefined;
        if (Array.isArray(value) || isRecord(value)) {
          if (prefixLength !== undefined) throw new TypeError("Prefix modifiers require a scalar");
          if (Array.isArray(value)) {
            if (value.length === 0) continue;
            const values = (value as readonly TemplateScalar[]).map(encode);
            if (explode) rendered.push(...values.map((item) => (named ? pair(name, item) : item)));
            else rendered.push(named ? pair(name, values.join(",")) : values.join(","));
          } else {
            const entries = Object.entries(value as Readonly<Record<string, TemplateScalar>>);
            if (!entries.length) continue;
            if (entries.some(([key]) => !safeKey(key)))
              throw new TypeError("Invalid URI template key");
            if (explode)
              rendered.push(...entries.map(([key, item]) => pair(encode(key), encode(item))));
            else {
              const joined = entries
                .flatMap(([key, item]) => [encode(key), encode(item)])
                .join(",");
              rendered.push(named ? pair(name, joined) : joined);
            }
          }
        } else {
          if (typeof value === "number" && !Number.isFinite(value))
            throw new TypeError("Invalid URI template number");
          const text = String(value);
          const encoded = encode(
            prefixLength === undefined ? text : [...text].slice(0, prefixLength).join(""),
          );
          rendered.push(named ? pair(name, encoded) : encoded);
        }
      }
      return rendered.length ? prefix + rendered.join(separator) : "";
    })
    .join("");
}

function matchParameters(
  value: unknown,
): value is Record<string, string | string[] | Record<string, string>> {
  return (
    isRecord(value) &&
    Object.values(value).every(
      (item) =>
        typeof item === "string" ||
        (Array.isArray(item) && item.every((v: unknown) => typeof v === "string")) ||
        (isRecord(item) && Object.values(item).every((v) => typeof v === "string")),
    )
  );
}

/** Typed expansion and strict de-substitution for RFC 6570 templates. */
export class UriTemplate<const T extends string> {
  readonly template: T;
  readonly #ast: TemplateAst;
  readonly #matcher: Rfc6570Matcher;

  constructor(template: T) {
    this.template = template;
    this.#ast = parseRfc6570(template);
    // The matcher declaration is missing strict mode and composite values.
    this.#matcher = uriTemplates(template) as unknown as Rfc6570Matcher;
  }

  expand(parameters: TemplateParameters<T>): ResourceUri {
    return resourceUri(expandRfc6570(this.#ast, parameters));
  }

  match(uri: string): MatchedTemplateParameters<T> | null {
    if (uri.length > 8192 || !isResourceUri(uri)) return null;
    try {
      // The matcher uses ordinary JS dictionaries internally. Restrict
      // special property names before calling it (including encoded ones).
      const decoded = decodeURIComponent(uri);
      if ([...reservedKeys].some((key) => decoded.includes(key))) return null;
      const result = this.#matcher.fromUri(uri, { strict: true });
      if (
        !matchParameters(result) ||
        Object.keys(result).some((name) => !this.#matcher.varNames.includes(name))
      )
        return null;
      // A de-substitution is ambiguous for composite values. Only accept
      // matches that round-trip exactly to the received URI.
      if (expandRfc6570(this.#ast, result) !== uri) return null;
      return result as MatchedTemplateParameters<T>;
    } catch {
      return null;
    }
  }
}

interface UriParts {
  scheme: string;
  authority: string;
  path: string;
}
function uriParts(uri: string): UriParts | null {
  if (!isResourceUri(uri)) return null;
  const match = /^([A-Za-z][A-Za-z0-9+.-]*):(?:\/\/([^/?#]*))?([^?#]*)/u.exec(uri);
  if (!match?.[1] || match[3] === undefined) return null;
  try {
    return {
      scheme: match[1].toLowerCase(),
      authority: match[2] ?? "",
      path: decodeURIComponent(match[3]),
    };
  } catch {
    return null;
  }
}

export type GuardReason =
  | "scheme_or_authority"
  | "outside_root"
  | "size_limit"
  | "invalid_contents";
function guardUri(root: string, uri: string): Outcome<Record<never, never>, GuardReason> {
  const base = uriParts(root),
    target = uriParts(uri);
  if (!base || !target || base.scheme !== target.scheme || base.authority !== target.authority) {
    return { ok: false, reason: "scheme_or_authority" };
  }
  const prefix = base.path.replace(/\/+$/u, "") + "/";
  const relative = target.path.slice(prefix.length);
  if (
    !target.path.startsWith(prefix) ||
    !safeRelative(relative) ||
    /%(?:2e|2f|5c|00)/iu.test(relative)
  ) {
    return { ok: false, reason: "outside_root" };
  }
  return { ok: true };
}
export function guardResource(
  root: string,
  uri: string,
  contents: FileContents,
  maxBytes: number,
): Outcome<Record<never, never>, GuardReason> {
  const pathCheck = guardUri(root, uri);
  if (!pathCheck.ok) return pathCheck;
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 0) return { ok: false, reason: "size_limit" };
  try {
    return contentBytes(contents).byteLength <= maxBytes
      ? { ok: true }
      : { ok: false, reason: "size_limit" };
  } catch {
    return { ok: false, reason: "invalid_contents" };
  }
}

export interface StaticRoute<C> {
  uri: string;
  contents: C;
}
export interface TemplateRoute<C, T extends string = string> {
  uriTemplate: T;
  variables: TemplateParameters<T>;
  contents: C;
}
/** Resolve declared finite variants, with static resources taking precedence. */
export function resolveResource<C>(
  uri: string,
  staticResources: readonly StaticRoute<C>[],
  templates: readonly TemplateRoute<C>[],
): Outcome<{ route: "static" | "template"; contents: C }, "not_found"> {
  const direct = staticResources.find((entry) => entry.uri === uri);
  if (direct) return { ok: true, route: "static", contents: direct.contents };
  const expanded = templates.find(
    (entry) => new UriTemplate(entry.uriTemplate).expand(entry.variables) === uri,
  );
  return expanded
    ? { ok: true, route: "template", contents: expanded.contents }
    : { ok: false, reason: "not_found" };
}

export interface ResourceOptions {
  root: ResourceUri;
  maxBytes: number;
  metadata?: ResourceMetadata;
  cacheHint?: CacheHint;
}

function checkedRead(
  uri: ResourceUri,
  contents: FileContents,
  options: ResourceOptions,
): ReadResourceResult {
  const check = guardResource(options.root, uri, contents, options.maxBytes);
  if (!check.ok) throw new ResourceNotFoundError(uri);
  return {
    ...cacheHintSchema.parse(options.cacheHint ?? { ttlMs: 0, cacheScope: "private" }),
    contents: [
      {
        uri,
        ...contents,
        ...(options.metadata?.mimeType !== undefined
          ? { mimeType: options.metadata.mimeType }
          : {}),
      },
    ],
  };
}

export function registerStaticResource(
  server: McpServer,
  name: string,
  uri: ResourceUri,
  contents: FileContents | ((ctx: ServerContext) => Awaitable<FileContents>),
  options: ResourceOptions,
): RegisteredResource {
  const check = guardUri(options.root, uri);
  if (!check.ok) throw new TypeError(check.reason);
  return server.registerResource(name, uri, options.metadata ?? {}, async (_uri, context) =>
    checkedRead(uri, typeof contents === "function" ? await contents(context) : contents, options),
  );
}

// ResourceTemplate uses the SDK's matcher by default. Adapt the RFC 6570
// matcher without replacing SDK registration, listing or wire handling.
class SdkTemplateAdapter<T extends string> extends SdkUriTemplate {
  readonly #typed: UriTemplate<T>;
  constructor(typed: UriTemplate<T>) {
    super(typed.template);
    this.#typed = typed;
  }
  override match(uri: string): Variables | null {
    const parameters = this.#typed.match(uri);
    if (parameters === null) return null;
    const entries = Object.entries(parameters).flatMap(
      ([key, value]): [string, string | string[]][] =>
        typeof value === "string" || Array.isArray(value) ? [[key, value]] : [],
    );
    return Object.fromEntries(entries);
  }
}

export function registerTemplateResource<const T extends string>(
  server: McpServer,
  name: string,
  template: UriTemplate<T>,
  options: ResourceOptions,
  read: (
    params: MatchedTemplateParameters<T>,
    uri: ResourceUri,
    context: ServerContext,
  ) => Awaitable<FileContents>,
): RegisteredResourceTemplate {
  return server.registerResource(
    name,
    new ResourceTemplate(new SdkTemplateAdapter(template), { list: undefined }),
    options.metadata ?? {},
    async (url, _variables, context) => {
      const uri = resourceUri(url.href);
      const params = template.match(uri);
      if (params === null || !guardUri(options.root, uri).ok) throw new ResourceNotFoundError(uri);
      return checkedRead(uri, await read(params, uri, context), options);
    },
  );
}

/** Collect a streamed value with a hard byte limit before sending the MCP result. */
export async function readBounded(
  stream: AsyncIterable<Uint8Array>,
  maxBytes: number,
  representation: "text" | "blob",
): Promise<FileContents> {
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 0) throw new RangeError("Invalid byte limit");
  let size = 0;
  const chunks: Uint8Array[] = [];
  for await (const chunk of stream) {
    size += chunk.byteLength;
    if (size > maxBytes) throw new RangeError("Resource byte limit exceeded");
    chunks.push(Uint8Array.from(chunk));
  }
  const bytes = Buffer.concat(chunks, size);
  return representation === "text"
    ? { text: strictUtf8(bytes) }
    : { blob: bytes.toString("base64") };
}

export interface CacheObservation extends CacheHint {
  receivedAtMs: number;
  nowMs: number;
  cachedFor: string;
  principal: string;
}
export function cacheFresh(input: CacheObservation): boolean {
  const age = input.nowMs - input.receivedAtMs;
  return (
    cacheHintSchema.safeParse(input).success &&
    Number.isSafeInteger(age) &&
    age >= 0 &&
    age < input.ttlMs &&
    (input.cacheScope === "public" || input.cachedFor === input.principal)
  );
}

export type CompleteToolResult = CallToolResult & { resultType: "complete" };
export type CompleteResourceResult = ReadResourceResult & CacheHint & { resultType: "complete" };
export interface OverflowPolicy extends CacheHint {
  thresholdBytes: number;
}
export interface OverflowResult {
  result: CompleteToolResult;
  stored: CompleteResourceResult | null;
}
function overflowLink(
  result: CompleteToolResult,
  uri: ResourceUri,
  size: number,
): CompleteToolResult {
  return {
    resultType: "complete",
    content: [
      { type: "resource_link", name: "Full result", uri, mimeType: "application/json", size },
    ],
    structuredContent: { overflow: true, sizeBytes: size },
    ...(result.isError !== undefined ? { isError: result.isError } : {}),
  };
}
function checkOverflowPolicy(policy: OverflowPolicy): void {
  cacheHintSchema.parse(policy);
  if (!Number.isSafeInteger(policy.thresholdBytes) || policy.thresholdBytes < 0)
    throw new RangeError("Invalid overflow threshold");
}
/** Pure overflow projection, useful with a caller-supplied store URI. */
export function planOverflow(
  result: CompleteToolResult,
  uri: ResourceUri,
  policy: OverflowPolicy,
): OverflowResult {
  checkOverflowPolicy(policy);
  const raw = canonicalJson(result);
  const size = utf8Length(raw);
  if (size <= policy.thresholdBytes) return { result, stored: null };
  return {
    result: overflowLink(result, uri, size),
    stored: {
      resultType: "complete",
      ttlMs: policy.ttlMs,
      cacheScope: policy.cacheScope,
      contents: [{ uri, mimeType: "application/json", text: raw }],
    },
  };
}

export interface OverflowStore {
  put(json: string, principal: string, hint: CacheHint): Awaitable<ResourceUri>;
  read(uri: ResourceUri, principal: string): Awaitable<CompleteResourceResult | undefined>;
}
interface OverflowEntry {
  json: string;
  principal: string;
  hint: CacheHint;
  receivedAtMs: number;
}
export interface MemoryOverflowOptions {
  root?: ResourceUri;
  maxEntries?: number;
  maxBytes?: number;
  now?: () => number;
}
export class MemoryOverflowStore implements OverflowStore {
  readonly root: ResourceUri;
  readonly #entries = new Map<ResourceUri, OverflowEntry>();
  readonly #maxEntries: number;
  readonly #maxBytes: number;
  readonly #now: () => number;

  constructor(options: MemoryOverflowOptions = {}) {
    this.root = options.root ?? resourceUri("mem://blitz-overflow/results");
    this.#maxEntries = options.maxEntries ?? 1024;
    this.#maxBytes = options.maxBytes ?? 64 * 1024 * 1024;
    if (
      !Number.isSafeInteger(this.#maxEntries) ||
      this.#maxEntries < 1 ||
      !Number.isSafeInteger(this.#maxBytes) ||
      this.#maxBytes < 1
    )
      throw new RangeError("Invalid overflow capacity");
    this.#now = options.now ?? Date.now;
  }
  put(json: string, principal: string, hint: CacheHint): ResourceUri {
    const validHint = cacheHintSchema.parse(hint);
    if (validHint.ttlMs === 0 || !principal)
      throw new RangeError("Overflow needs a positive lifetime and authorization context");
    const now = this.#now();
    let bytes = utf8Length(json);
    for (const [key, entry] of this.#entries) {
      if (now - entry.receivedAtMs >= entry.hint.ttlMs) this.#entries.delete(key);
      else bytes += utf8Length(entry.json);
    }
    if (bytes > this.#maxBytes || this.#entries.size >= this.#maxEntries)
      throw new RangeError("Overflow store capacity exceeded");
    const uri = resourceUri(this.root.replace(/\/$/u, "") + "/" + randomUUID());
    this.#entries.set(uri, { json, principal, hint: validHint, receivedAtMs: now });
    return uri;
  }
  read(uri: ResourceUri, principal: string): CompleteResourceResult | undefined {
    const entry = this.#entries.get(uri);
    if (!entry) return undefined;
    const now = this.#now();
    if (
      !cacheFresh({
        ...entry.hint,
        receivedAtMs: entry.receivedAtMs,
        nowMs: now,
        cachedFor: entry.principal,
        principal,
      })
    )
      return undefined;
    return {
      resultType: "complete",
      cacheScope: entry.hint.cacheScope,
      ttlMs: entry.hint.ttlMs - (now - entry.receivedAtMs),
      contents: [{ uri, mimeType: "application/json", text: entry.json }],
    };
  }
}

/** Apply to the complete-result branch of a tool handler; other result kinds are not spilled. */
export async function spillToolResult(
  result: CallToolResult,
  store: OverflowStore,
  principal: string,
  policy: OverflowPolicy,
): Promise<CallToolResult> {
  checkOverflowPolicy(policy);
  if (result.resultType !== undefined && result.resultType !== "complete") return result;
  const complete: CompleteToolResult = { ...result, resultType: "complete" };
  const raw = canonicalJson(complete);
  const bytes = utf8Length(raw);
  if (bytes <= policy.thresholdBytes) return result;
  const uri = await store.put(raw, principal, policy);
  return overflowLink(complete, uri, bytes);
}

export function overflowMiddleware<A, R extends CallToolResult>(
  handler: (args: A, context: ServerContext) => Awaitable<R>,
  store: OverflowStore,
  principal: (context: ServerContext) => string,
  policy: OverflowPolicy,
): (args: A, context: ServerContext) => Promise<CallToolResult> {
  return async (args, context) =>
    spillToolResult(await handler(args, context), store, principal(context), policy);
}
export function attachOverflowStore(
  server: McpServer,
  store: OverflowStore,
  root: ResourceUri,
  principal: (context: ServerContext) => string,
): RegisteredResourceTemplate {
  return server.registerResource(
    "overflow",
    new ResourceTemplate(root.replace(/\/$/u, "") + "/{id}", { list: undefined }),
    { mimeType: "application/json" },
    async (url, _vars, context) => {
      const uri = resourceUri(url.href);
      if (!guardUri(root, uri).ok) throw new ResourceNotFoundError(uri);
      const result = await store.read(uri, principal(context));
      if (result === undefined) throw new ResourceNotFoundError(uri);
      return result;
    },
  );
}

type ListEvent = (typeof listFilters)[keyof typeof listFilters];
export type SubscriptionEvent =
  | { method: ListEvent }
  | { method: "notifications/resources/updated"; uri: string };
export { intersectSubscriptions };

/** Per-stream filter used by custom event transports; SDK serving entries also provide a listen engine. */
export class Subscription {
  readonly id: SubscriptionId;
  readonly #filter: SubscriptionFilter;
  #acknowledged = false;
  #closed = false;

  constructor(id: SubscriptionId, requested: SubscriptionFilter, supported: SubscriptionFilter) {
    this.id = subscriptionId(id);
    this.#filter = intersectSubscriptions(requested, supported);
  }
  acknowledge(): JSONRPCNotification {
    if (this.#closed || this.#acknowledged)
      throw new Error("Subscription already acknowledged or closed");
    this.#acknowledged = true;
    return this.#notification("notifications/subscriptions/acknowledged", {
      notifications: structuredClone(this.#filter),
    });
  }
  event(event: SubscriptionEvent): JSONRPCNotification | undefined {
    if (!this.#acknowledged || this.#closed) return undefined;
    if (event.method === "notifications/resources/updated") {
      return this.#filter.resourceSubscriptions?.includes(event.uri) === true
        ? this.#notification(event.method, { uri: event.uri })
        : undefined;
    }
    for (const key of Object.keys(listFilters) as (keyof typeof listFilters)[]) {
      if (listFilters[key] === event.method && this.#filter[key] === true)
        return this.#notification(event.method);
    }
    return undefined;
  }
  close(): void {
    this.#closed = true;
  }
  #notification(method: string, fields: Record<string, unknown> = {}): JSONRPCNotification {
    return {
      jsonrpc: "2.0",
      method,
      params: { ...fields, _meta: { "io.modelcontextprotocol/subscriptionId": this.id } },
    };
  }
}
