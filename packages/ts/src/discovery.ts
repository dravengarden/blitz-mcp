import type { Client, DiscoverResult, ServerCapabilities } from "@modelcontextprotocol/client";
import type {
  JSONRPCRequest,
  Tool,
  McpServer,
  RegisteredTool,
  StandardSchemaWithJSON,
} from "@modelcontextprotocol/server";
import { z } from "zod";
import {
  canonicalJson,
  compareStrings,
  isRecord,
  MCP_NAMESPACE,
  PROTOCOL_VERSION,
  utf8Length,
  type Outcome,
} from "./types.js";
import { assertStableCapabilities } from "./internal/data.js";
import { validApplicationSchema } from "./internal/json-schema.js";

export const SERVER_CARD_SCHEMA =
  "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json" as const;
export const REGISTRY_SERVER_SCHEMA =
  "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json" as const;
export const SERVER_CARD_MEDIA_TYPE = "application/mcp-server-card+json" as const;
export const AI_CATALOG_PATH = "/.well-known/ai-catalog.json" as const;

const httpsUrl = z
  .url()
  .refine(
    (raw) => /^https:\/\/[^\s]+$/u.test(raw) && !new URL(raw).username && !new URL(raw).password,
  );
const serverName = z
  .string()
  .max(200)
  .regex(/^[A-Za-z0-9.-]+\/[A-Za-z0-9._-]+$/u);
const remote = z.looseObject({ type: z.literal("streamable-http"), url: httpsUrl });
const cardRemote = remote
  .extend({
    supportedProtocolVersions: z.tuple([z.literal(PROTOCOL_VERSION)]).optional(),
    extensionsInfo: z.record(z.string(), z.record(z.string(), z.unknown())).optional(),
  })
  .refine((value) => {
    try {
      assertStableCapabilities({ extensions: value.extensionsInfo });
      return true;
    } catch {
      return false;
    }
  });
const repository = z.looseObject({ url: httpsUrl, source: z.string().optional() });

export interface Remote {
  type: "streamable-http";
  url: string;
}
export interface ServerCardRemote extends Remote {
  supportedProtocolVersions?: [typeof PROTOCOL_VERSION] | undefined;
  extensionsInfo?: Record<string, Record<string, unknown>> | undefined;
}
export interface ServerCard {
  $schema: typeof SERVER_CARD_SCHEMA;
  name: string;
  version: string;
  description: string;
  remotes: ServerCardRemote[];
  title?: string | undefined;
  websiteUrl?: string | undefined;
  repository?: { url: string; source?: string | undefined } | undefined;
  _meta?: Record<string, unknown> | undefined;
}
export const serverCardSchema: z.ZodType<ServerCard> = z.looseObject({
  $schema: z.literal(SERVER_CARD_SCHEMA),
  name: serverName,
  version: z.string().min(1),
  description: z.string().min(1),
  remotes: z.array(cardRemote).min(1),
  title: z.string().optional(),
  websiteUrl: httpsUrl.optional(),
  repository: repository.optional(),
  _meta: z.record(z.string(), z.unknown()).optional(),
  tools: z.never().optional(),
  resources: z.never().optional(),
  prompts: z.never().optional(),
});
export type AiCatalogEntry = { identifier: string; type: typeof SERVER_CARD_MEDIA_TYPE } & (
  | { url: string; data?: undefined }
  | { data: ServerCard; url?: undefined }
);
export interface AiCatalog {
  specVersion: "1.0";
  entries: AiCatalogEntry[];
}
const catalogEntryBase = z.looseObject({
  identifier: z.string().regex(/^urn:air:[^:]+:mcp:[^:]+$/u),
  type: z.literal(SERVER_CARD_MEDIA_TYPE),
});
export const aiCatalogSchema: z.ZodType<AiCatalog> = z.looseObject({
  specVersion: z.literal("1.0"),
  entries: z.array(
    z.union([
      catalogEntryBase.extend({ url: httpsUrl, data: z.never().optional() }),
      catalogEntryBase.extend({ data: serverCardSchema, url: z.never().optional() }),
    ]),
  ),
});
export interface RegistryPackage {
  registryType: "npm" | "pypi" | "crates" | "oci" | "mcpb" | "nuget";
  identifier: string;
  version: string;
  transport: { type: "stdio" };
}
export interface RegistryServer {
  $schema: typeof REGISTRY_SERVER_SCHEMA;
  name: string;
  description: string;
  version: string;
  remotes?: Remote[] | undefined;
  packages?: RegistryPackage[] | undefined;
  repository?: { url: string; source?: string | undefined } | undefined;
  websiteUrl?: string | undefined;
}
export const registryServerSchema: z.ZodType<RegistryServer> = z
  .looseObject({
    $schema: z.literal(REGISTRY_SERVER_SCHEMA),
    name: serverName,
    description: z.string().min(1).max(100),
    version: z.string().min(1),
    remotes: z.array(remote).min(1).optional(),
    packages: z
      .array(
        z.looseObject({
          registryType: z.enum(["npm", "pypi", "crates", "oci", "mcpb", "nuget"]),
          identifier: z.string().min(1),
          version: z.string().min(1),
          transport: z.looseObject({ type: z.literal("stdio") }),
        }),
      )
      .min(1)
      .optional(),
    repository: repository.optional(),
    websiteUrl: httpsUrl.optional(),
  })
  .refine((value) => value.remotes !== undefined || value.packages !== undefined);

export function serverCard(data: Omit<ServerCard, "$schema">): ServerCard {
  return serverCardSchema.parse({ ...data, $schema: SERVER_CARD_SCHEMA });
}
export function aiCatalog(entries: AiCatalogEntry[]): AiCatalog {
  return aiCatalogSchema.parse({ specVersion: "1.0", entries });
}
export function registryServer(data: Omit<RegistryServer, "$schema">): RegistryServer {
  return registryServerSchema.parse({ ...data, $schema: REGISTRY_SERVER_SCHEMA });
}
export function serverCardUrl(endpoint: URL): URL {
  const url = new URL(endpoint);
  url.pathname = url.pathname.replace(/\/$/u, "") + "/server-card";
  url.search = "";
  url.hash = "";
  return url;
}

/** Discover a configured endpoint; no automatic fetching of catalog-provided links. */
export async function fetchServerCard(
  endpoint: URL,
  fetcher: typeof fetch = fetch,
): Promise<ServerCard> {
  const response = await fetcher(serverCardUrl(endpoint), {
    redirect: "error",
    headers: { accept: SERVER_CARD_MEDIA_TYPE },
  });
  if (!response.ok) throw new Error("Server Card request failed");
  return serverCardSchema.parse(await response.json());
}

export function discoveryResponse(document: ServerCard | AiCatalog): Response {
  const isCard = "$schema" in document;
  const value = isCard ? serverCardSchema.parse(document) : aiCatalogSchema.parse(document);
  return Response.json(value, {
    headers: { "content-type": isCard ? SERVER_CARD_MEDIA_TYPE : "application/json" },
  });
}

/** Capabilities are authoritative only after live server/discover. */
export function negotiateDiscovery(
  result: DiscoverResult,
  requestedExtensions: readonly string[] = [],
): {
  protocolVersion: typeof PROTOCOL_VERSION;
  capabilities: ServerCapabilities;
  extensions: string[];
} {
  if (result.supportedVersions.length !== 1 || result.supportedVersions[0] !== PROTOCOL_VERSION)
    throw new Error("Unsupported MCP protocol version");
  assertStableCapabilities(result.capabilities);
  const extensions = [...new Set(requestedExtensions)]
    .filter((name) => Object.hasOwn(result.capabilities.extensions ?? {}, name))
    .sort(compareStrings);
  return { protocolVersion: PROTOCOL_VERSION, capabilities: result.capabilities, extensions };
}
export async function discover(
  client: Client,
  requestedExtensions: readonly string[] = [],
): Promise<ReturnType<typeof negotiateDiscovery>> {
  return negotiateDiscovery(await client.discover(), requestedExtensions);
}

export interface ToolCatalogEntry {
  name: string;
  inputSchema: Record<string, unknown>;
  outputSchema?: Record<string, unknown> | undefined;
}
export type ToolCatalogOutcome<T extends ToolCatalogEntry> = Outcome<
  {
    tools: T[];
    schemaBytes: number;
  },
  "duplicate_name" | "invalid_schema" | "schema_budget"
>;
export function orderTools<T extends ToolCatalogEntry>(
  tools: readonly T[],
  schemaBudgetBytes: number,
): ToolCatalogOutcome<T> {
  const sorted = [...tools].sort((a, b) => compareStrings(a.name, b.name));
  if (new Set(sorted.map((tool) => tool.name)).size !== sorted.length)
    return { ok: false, reason: "duplicate_name" };
  let schemaBytes = 0;
  for (const tool of sorted) {
    if (
      typeof tool.name !== "string" ||
      !tool.name ||
      !validApplicationSchema(tool.inputSchema) ||
      tool.inputSchema.type !== "object" ||
      (tool.outputSchema !== undefined && !validApplicationSchema(tool.outputSchema))
    )
      return { ok: false, reason: "invalid_schema" };
    schemaBytes += utf8Length(canonicalJson(tool.inputSchema));
    if (tool.outputSchema !== undefined)
      schemaBytes += utf8Length(canonicalJson(tool.outputSchema));
  }
  if (!Number.isSafeInteger(schemaBudgetBytes) || schemaBytes > schemaBudgetBytes)
    return { ok: false, reason: "schema_budget" };
  return { ok: true, tools: sorted, schemaBytes };
}

/** A deterministic catalog function usable in a low-level tools/list handler. */
export function toolCatalog(tools: readonly Tool[], schemaBudgetBytes: number): { tools: Tool[] } {
  const result = orderTools(tools, schemaBudgetBytes);
  if (!result.ok) throw new Error(result.reason);
  return { tools: result.tools };
}

export interface IdentifiedTool {
  name: string;
  registration: RegisteredTool;
}

function schemaJson(
  schema: StandardSchemaWithJSON | undefined,
  io: "input" | "output",
): Record<string, unknown> {
  if (schema === undefined) return { type: "object", properties: {} };
  const convert = schema["~standard"].jsonSchema;
  if (!convert) throw new TypeError("Tool schema must supply its JSON Schema representation");
  const json = convert[io]({ target: "draft-2020-12" });
  if (!isRecord(json)) throw new TypeError("Tool schema must be an object");
  return io === "input" && json.type === undefined ? { type: "object", ...json } : json;
}

/**
 * Install a deterministic tools/list view over SDK registration handles.
 * Call after registering all tools; the handles retain enable/disable and
 * schema changes. No tool/call handler or application surface is replaced.
 */
export function installOrderedToolCatalog(
  server: McpServer,
  entries: readonly IdentifiedTool[],
  schemaBudgetBytes: number,
): void {
  const list = (): { tools: Tool[] } =>
    toolCatalog(
      entries
        .filter((entry) => entry.registration.enabled)
        .map(({ name, registration }) => {
          const inputSchema = schemaJson(registration.inputSchema, "input");
          if (inputSchema.type !== "object")
            throw new TypeError("Tool input schema must describe an object");
          return {
            name,
            inputSchema: { ...inputSchema, type: "object" as const },
            ...(registration.title !== undefined ? { title: registration.title } : {}),
            ...(registration.description !== undefined
              ? { description: registration.description }
              : {}),
            ...(registration.annotations !== undefined
              ? { annotations: registration.annotations }
              : {}),
            ...(registration.icons !== undefined ? { icons: registration.icons } : {}),
            ...(registration._meta !== undefined ? { _meta: registration._meta } : {}),
            ...(registration.outputSchema !== undefined
              ? { outputSchema: schemaJson(registration.outputSchema, "output") }
              : {}),
          };
        }),
      schemaBudgetBytes,
    );
  list();
  server.server.setRequestHandler("tools/list", list);
}

export interface RoutingHeaders {
  "Mcp-Method": string;
  "Mcp-Protocol-Version": typeof PROTOCOL_VERSION;
  "Mcp-Name"?: string;
}
const nameFields: Readonly<Record<string, string>> = Object.freeze({
  "tools/call": "name",
  "prompts/get": "name",
  "resources/read": "uri",
  "skills/get": "uri",
  "resources/directory/read": "uri",
  "tasks/get": "taskId",
  "tasks/update": "taskId",
  "tasks/cancel": "taskId",
});
export function routingHeaders(request: Pick<JSONRPCRequest, "method" | "params">): RoutingHeaders {
  const { method, params } = request;
  if (!method || params?._meta?.[MCP_NAMESPACE + "protocolVersion"] !== PROTOCOL_VERSION) {
    throw new TypeError("Missing released protocol envelope");
  }
  const capabilities = params._meta[MCP_NAMESPACE + "clientCapabilities"];
  if (!isRecord(capabilities)) throw new TypeError("Missing client capabilities");
  const result: RoutingHeaders = { "Mcp-Method": method, "Mcp-Protocol-Version": PROTOCOL_VERSION };
  if (Object.hasOwn(nameFields, method)) {
    const field = nameFields[method];
    const name = field === undefined ? undefined : params[field];
    if (typeof name !== "string" || !name) throw new TypeError("Missing routing name");
    result["Mcp-Name"] = name;
  }
  return result;
}
export function checkRoutingHeaders(
  request: Pick<JSONRPCRequest, "method" | "params">,
  received?: HeadersInit,
): Outcome<{ headers: RoutingHeaders }, "header_mismatch"> {
  const headers = routingHeaders(request);
  if (received !== undefined) {
    const actual = new Headers(received);
    if (
      Object.entries(headers).some(([key, value]) => actual.get(key) !== value) ||
      (!headers["Mcp-Name"] && actual.has("Mcp-Name"))
    )
      return { ok: false, reason: "header_mismatch" };
  }
  return { ok: true, headers };
}
