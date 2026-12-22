/** Strict stateless stdio for local servers. Node only; HTTP hosts do not load it. */
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import {
  McpServer,
  type Implementation,
  type McpServerFactory,
} from "@modelcontextprotocol/server";
import { serveStdio as serve, type StdioServerHandle } from "@modelcontextprotocol/server/stdio";
import {
  connectClient,
  createClient,
  type Client,
  type ClientOptions,
  type ModernConnectOptions,
} from "./client.js";
import { assertStableCapabilities } from "./internal/data.js";

/** Serve on stdin and stdout. Write logs to stderr; there is no legacy handshake. */
export function serveStdio(factory: McpServerFactory): StdioServerHandle {
  return serve(
    async (context) => {
      const created = await factory(context);
      const server = created instanceof McpServer ? created.server : created;
      assertStableCapabilities(server.getCapabilities());
      return created;
    },
    { legacy: "reject" },
  );
}

export interface StdioCommand {
  readonly command: string;
  readonly args?: readonly string[];
  /** Complete environment of the server. Default: the SDK's small safe subset. */
  readonly env?: Readonly<Record<string, string>>;
}

/** Start a local server and connect with the pinned discovery flow. */
export async function connectStdio(
  server: StdioCommand,
  info: Implementation,
  options: ClientOptions = {},
  connectOptions?: ModernConnectOptions,
): Promise<Client> {
  const client = createClient(info, options);
  const transport = new StdioClientTransport({
    command: server.command,
    args: [...(server.args ?? [])],
    ...(server.env !== undefined ? { env: { ...server.env } } : {}),
  });
  await connectClient(client, transport, connectOptions);
  return client;
}
