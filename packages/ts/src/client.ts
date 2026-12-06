import {
  Client,
  StreamableHTTPClientTransport,
  type ClientOptions as SdkClientOptions,
  type ConnectOptions,
  type Implementation,
  type DiscoverResult,
  type ReadResourceResult,
  type ResourceLink,
  type StreamableHTTPClientTransportOptions,
  type Transport,
  type SubscriptionFilter,
  type McpSubscription,
  type RequestOptions,
  type CallToolResult,
} from "@modelcontextprotocol/client";
import { assertStableCapabilities } from "./internal/data.js";
import { PROTOCOL_VERSION, resourceUri, type ResourceUri } from "./types.js";

export type ClientOptions = Omit<
  SdkClientOptions,
  "versionNegotiation" | "supportedProtocolVersions"
>;
export type HttpClientOptions = Omit<
  StreamableHTTPClientTransportOptions,
  "sessionId" | "protocolVersion"
>;
export interface ModernConnectOptions extends Omit<ConnectOptions, "prior"> {
  /** A fresh server/discover snapshot from this same origin and authorization context. */
  priorDiscovery?: DiscoverResult;
}

function checkDiscovery(result: DiscoverResult): void {
  if (result.supportedVersions.length !== 1 || result.supportedVersions[0] !== PROTOCOL_VERSION) {
    throw new Error("Peer does not implement the released MCP profile");
  }
  assertStableCapabilities(result.capabilities);
}

/** The SDK client pinned to the released stateless profile; no probing fallback. */
export function createClient(info: Implementation, options: ClientOptions = {}): Client {
  assertStableCapabilities(options.capabilities ?? {});
  if (options.responseCacheStore !== undefined && !options.cachePartition) {
    throw new TypeError("Shared response caches require an authorization-context partition");
  }
  return new Client(info, {
    ...options,
    supportedProtocolVersions: [PROTOCOL_VERSION],
    versionNegotiation: { mode: { pin: PROTOCOL_VERSION } },
    enforceStrictCapabilities: options.enforceStrictCapabilities ?? true,
  });
}

/**
 * Connect with the pinned discovery flow. On failure the transport is closed.
 * Use a fresh client per origin and authorization context.
 */
export async function connectClient(
  client: Client,
  transport: Transport,
  options?: ModernConnectOptions,
): Promise<void> {
  try {
    const { priorDiscovery, ...requestOptions } = options ?? {};
    if (Object.hasOwn(requestOptions, "prior"))
      throw new TypeError("Use priorDiscovery for the released protocol");
    if (priorDiscovery !== undefined) checkDiscovery(priorDiscovery);
    client.setVersionNegotiation({ mode: { pin: PROTOCOL_VERSION } });
    await client.connect(transport, {
      ...requestOptions,
      ...(priorDiscovery !== undefined
        ? { prior: { kind: "modern", discover: priorDiscovery } as const }
        : {}),
    });
    if (client.getNegotiatedProtocolVersion() !== PROTOCOL_VERSION) {
      throw new Error("Peer did not negotiate the released MCP profile");
    }
    const result = client.getDiscoverResult();
    if (result === undefined) throw new Error("Missing discovery result");
    checkDiscovery(result);
  } catch (error) {
    await client.close();
    throw error;
  }
}

export async function connectHttp(
  endpoint: URL,
  info: Implementation,
  options: ClientOptions = {},
  transportOptions: HttpClientOptions = {},
  connectOptions?: ModernConnectOptions,
): Promise<Client> {
  if (Object.hasOwn(transportOptions, "sessionId"))
    throw new TypeError("Session IDs are not supported");
  const client = createClient(info, options);
  const transport = new StreamableHTTPClientTransport(endpoint, {
    ...transportOptions,
    protocolVersion: PROTOCOL_VERSION,
  });
  await connectClient(client, transport, connectOptions);
  return client;
}

/** Extract resource links without fetching them or interpreting their URI as an HTTP URL. */
export function resourceLinks(result: CallToolResult): ResourceLink[] {
  return result.content.filter((item): item is ResourceLink => item.type === "resource_link");
}

/** Lazy fetch over the same MCP connection (and authorization context). */
export function readLinkedResource(
  client: Client,
  link: Pick<ResourceLink, "uri">,
  options?: RequestOptions,
): Promise<ReadResourceResult> {
  const uri: ResourceUri = resourceUri(link.uri);
  return client.readResource({ uri }, options);
}

export function listen(
  client: Client,
  filter: SubscriptionFilter,
  options?: RequestOptions,
): Promise<McpSubscription> {
  if (client.getNegotiatedProtocolVersion() !== PROTOCOL_VERSION)
    throw new Error("Client is not connected to a released MCP server");
  return client.listen(filter, options);
}

export { Client };
export type {
  Implementation,
  Transport,
  RequestOptions,
  McpSubscription,
  SubscriptionFilter,
  CallToolResult,
  ReadResourceResult,
  ResourceLink,
} from "@modelcontextprotocol/client";
