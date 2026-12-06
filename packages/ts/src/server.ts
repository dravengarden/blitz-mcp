import {
  createMcpHandler,
  McpServer,
  readRequestBody,
  isJsonContentType,
  specTypeSchemas,
  type CreateMcpHandlerOptions,
  type Implementation,
  type McpHttpHandler,
  type McpServerFactory,
  type McpServerOptions,
  type McpHandlerRequestOptions,
  type SubscriptionFilter,
} from "@modelcontextprotocol/server";
import { assertStableCapabilities } from "./internal/data.js";
import { intersectSubscriptions } from "./internal/subscriptions.js";
import { isRecord, MCP_NAMESPACE, PROTOCOL_VERSION, type Awaitable } from "./types.js";

export type ServerOptions = Omit<McpServerOptions, "supportedProtocolVersions" | "inputRequired">;
export interface SubscriptionPolicyContext {
  request: Request;
  authInfo: McpHandlerRequestOptions["authInfo"];
}
export interface HttpHandlerOptions extends Omit<CreateMcpHandlerOptions, "legacy"> {
  /**
   * Optional authorization-context filter for subscriptions/listen.
   * Return the supported subset; it is intersected with the requested
   * filter before the official SDK opens or acknowledges the stream.
   */
  subscriptionPolicy?: (
    requested: SubscriptionFilter,
    context: SubscriptionPolicyContext,
  ) => Awaitable<SubscriptionFilter>;
}

/** Construct a fresh SDK server. Serve via createHttpHandler or the SDK's strict serving entry. */
export function createServer(info: Implementation, options: ServerOptions = {}): McpServer {
  assertStableCapabilities(options.capabilities ?? {});
  return new McpServer(info, {
    ...options,
    supportedProtocolVersions: [PROTOCOL_VERSION],
    inputRequired: { legacyShim: false },
  });
}

function rejection(id: unknown, status: number, code: number, message: string): Response {
  return Response.json(
    {
      jsonrpc: "2.0",
      id:
        typeof id === "string" || (typeof id === "number" && Number.isSafeInteger(id)) ? id : null,
      error: { code, message },
    },
    { status },
  );
}

/**
 * Stateless Fetch API server. Long-lived stores and providers belong outside
 * the factory; each request receives a new SDK server. No session fallback.
 */
export function createHttpHandler(
  factory: McpServerFactory,
  options: HttpHandlerOptions = {},
): McpHttpHandler {
  const { subscriptionPolicy, ...sdkOptions } = options;
  const instance = createMcpHandler(
    async (context) => {
      const created = await factory(context);
      const server = created instanceof McpServer ? created.server : created;
      assertStableCapabilities(server.getCapabilities());
      return created;
    },
    { ...sdkOptions, legacy: "reject" },
  );
  return {
    ...instance,
    async fetch(request, requestOptions) {
      // The SDK owns JSON-RPC/routing/transport validation. This small
      // projection adds the Blitz profile's draft isolation and optional
      // per-request subscription authorization before SDK dispatch.
      if (request.method !== "POST" || !isJsonContentType(request.headers.get("content-type"))) {
        return instance.fetch(request, requestOptions);
      }
      let body: unknown = requestOptions?.parsedBody;
      if (body === undefined) {
        try {
          const read = await readRequestBody(request, sdkOptions.maxRequestBodySize);
          if (read.tooLarge) return rejection(null, 413, -32000, "Request body too large");
          body = JSON.parse(read.text) as unknown;
        } catch {
          return rejection(null, 400, -32700, "Invalid JSON request body");
        }
      }
      if (isRecord(body) && isRecord(body.params) && isRecord(body.params._meta)) {
        const meta = body.params._meta;
        const id = body.id;
        try {
          const capabilities = meta[MCP_NAMESPACE + "clientCapabilities"];
          if (isRecord(capabilities)) assertStableCapabilities(capabilities);
          if (Object.hasOwn(meta, MCP_NAMESPACE + "server-variant"))
            throw new TypeError("Draft capability");
        } catch {
          return rejection(id, 400, -32602, "Experimental extensions are not enabled");
        }
        if (body.method === "subscriptions/listen" && subscriptionPolicy !== undefined) {
          const parsed = specTypeSchemas.SubscriptionFilter["~standard"].validate(
            body.params.notifications,
          );
          if (parsed.issues !== undefined)
            return rejection(id, 400, -32602, "Invalid subscription filter");
          try {
            const allowed = await subscriptionPolicy(parsed.value, {
              request,
              authInfo: requestOptions?.authInfo,
            });
            const valid = specTypeSchemas.SubscriptionFilter["~standard"].validate(allowed);
            if (valid.issues !== undefined) throw new TypeError("Invalid allowed filter");
            body = {
              ...body,
              params: {
                ...body.params,
                notifications: intersectSubscriptions(parsed.value, valid.value),
              },
            };
          } catch {
            return rejection(id, 403, -32602, "Subscription not available");
          }
        }
      }
      return instance.fetch(request, { ...requestOptions, parsedBody: body });
    },
  };
}

export { McpServer };
export type {
  Implementation,
  ServerContext,
  RegisteredTool,
  CallToolResult,
  InputRequiredResult,
  McpRequestContext,
  McpHttpHandler,
} from "@modelcontextprotocol/server";
