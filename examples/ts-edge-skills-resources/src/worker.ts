import {
  createHttpHandler,
  createServer,
  inputSchema,
  outputSchema,
  PROTOCOL_VERSION,
  registerTypedTool,
  resourceUri,
  type McpServer,
} from "blitz-mcp";
import {
  AI_CATALOG_PATH,
  aiCatalog,
  discoveryResponse,
  installOrderedToolCatalog,
  registryServerSchema,
  serverCard,
  SERVER_CARD_MEDIA_TYPE,
} from "blitz-mcp/discovery";
import { registerStaticResource, registerTemplateResource, UriTemplate } from "blitz-mcp/resources";
import { attachSkills, MemorySkillProvider, SKILLS_EXTENSION } from "blitz-mcp/skills";
import { z } from "zod";
import manifest from "../server.json" with { type: "json" };
import { skillFiles } from "./.generated/skills.js";

const registry = registryServerSchema.parse(manifest);
const card = serverCard({
  name: registry.name,
  version: registry.version,
  description: registry.description,
  remotes: (registry.remotes ?? []).map((remote) => ({
    ...remote,
    supportedProtocolVersions: [PROTOCOL_VERSION],
    extensionsInfo: { [SKILLS_EXTENSION]: { directoryRead: true } },
  })),
});
const catalog = aiCatalog([
  {
    identifier: "urn:air:example.test:mcp:ts-edge-skills-resources",
    type: SERVER_CARD_MEDIA_TYPE,
    data: card,
  },
]);

// This is an immutable, bundled public dataset. There is no per-client state,
// filesystem access, secret, or cross-request write in the edge handler.
const provider = new MemorySkillProvider(skillFiles);
const regions = z.enum(["north", "south"]);
const statuses = {
  north: { status: "normal", delayMinutes: 2 },
  south: { status: "delayed", delayMinutes: 7 },
} as const;
const bulletin = new UriTemplate("mem://edge/regions/{region}{?units}");
const root = resourceUri("mem://edge");
const publicCache = { ttlMs: 60_000, cacheScope: "public" } as const;
const summary = z.object({
  region: regions,
  status: z.enum(["normal", "delayed"]),
  bulletinUri: z.string(),
});

function makeServer(): McpServer {
  const server = createServer(
    { name: registry.name, version: registry.version },
    { cacheHints: { "server/discover": publicCache, "tools/list": publicCache } },
  );
  attachSkills(server, { providers: [provider], directoryRead: true, cacheHint: publicCache });
  registerStaticResource(
    server,
    "Region index",
    resourceUri("mem://edge/index"),
    { text: JSON.stringify({ regions: regions.options, synthetic: true }) },
    { root, maxBytes: 1024, cacheHint: publicCache, metadata: { mimeType: "application/json" } },
  );
  // A conservative uncached policy: this value is documentation for one
  // request, not a claim that private caching provides authorization.
  registerStaticResource(
    server,
    "Request policy",
    resourceUri("mem://edge/request-policy"),
    { text: "Read-only sample; no user-specific data." },
    { root, maxBytes: 256, cacheHint: { ttlMs: 0, cacheScope: "private" } },
  );
  registerTemplateResource(
    server,
    "Regional bulletin",
    bulletin,
    { root, maxBytes: 1024, cacheHint: publicCache, metadata: { mimeType: "application/json" } },
    ({ region, units }) => {
      const key = regions.parse(region);
      const display = z.enum(["minutes", "seconds"]).parse(units ?? "minutes");
      const value = statuses[key];
      return {
        text: JSON.stringify({
          region: key,
          status: value.status,
          delay: value.delayMinutes * (display === "seconds" ? 60 : 1),
          units: display,
          synthetic: true,
        }),
      };
    },
  );

  const registration = registerTypedTool(
    server,
    "region_status",
    {
      description: "Locate a synthetic regional service bulletin.",
      inputSchema: inputSchema({ region: regions }),
      outputSchema: outputSchema(summary),
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    ({ region }) => ({
      region,
      status: statuses[region].status,
      bulletinUri: bulletin.expand({ region, units: "minutes" }),
    }),
  );
  installOrderedToolCatalog(server, [{ name: "region_status", registration }], 4096);
  return server;
}

export interface EdgeHandler {
  fetch(request: Request): Promise<Response>;
  close(): Promise<void>;
}

/** One SDK server per request, on both Workers and the local Fetch adapter. */
export function createEdgeHandler(): EdgeHandler {
  const mcp = createHttpHandler(makeServer, { maxRequestBodySize: 64 * 1024 });
  return {
    async fetch(request) {
      const url = new URL(request.url);
      const origin = request.headers.get("origin");
      // This example does not enable cross-origin browser access.
      if (origin !== null && origin !== url.origin) return new Response(null, { status: 403 });
      if (url.pathname === "/mcp") return mcp.fetch(request);
      if (request.method !== "GET") return new Response(null, { status: 405 });
      if (url.pathname === "/mcp/server-card") return discoveryResponse(card);
      if (url.pathname === AI_CATALOG_PATH) return discoveryResponse(catalog);
      if (url.pathname === "/server.json") return Response.json(registry);
      return new Response(null, { status: 404 });
    },
    close: () => mcp.close(),
  };
}

const handler = createEdgeHandler();
const worker: { fetch(request: Request): Promise<Response> } = {
  fetch: (request) => handler.fetch(request),
};
export default worker;
