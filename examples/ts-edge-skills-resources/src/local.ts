import { once } from "node:events";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createEdgeHandler, type EdgeHandler } from "./worker.js";

export interface LocalServer {
  endpoint: URL;
  close(): Promise<void>;
}

// Keep this adapter out of the Worker entrypoint. It only translates the
// loopback Node transport to the same Fetch contract used in production.
async function handle(
  handler: EdgeHandler,
  incoming: IncomingMessage,
  outgoing: ServerResponse,
  authority: string,
): Promise<void> {
  const abort = new AbortController();
  outgoing.on("close", () => abort.abort());
  try {
    if (incoming.headers.host !== authority) {
      outgoing.writeHead(403).end();
      return;
    }
    const raw = incoming.url ?? "/";
    if (!raw.startsWith("/") || raw.startsWith("//")) {
      outgoing.writeHead(400).end();
      return;
    }
    const url = new URL(raw, "http://" + authority);
    if (url.host !== authority || url.protocol !== "http:") {
      outgoing.writeHead(400).end();
      return;
    }
    const method = incoming.method ?? "GET";
    const headers = new Headers();
    for (const [name, value] of Object.entries(incoming.headers)) {
      if (Array.isArray(value)) {
        for (const item of value) headers.append(name, item);
      } else if (value !== undefined) headers.set(name, value);
    }
    const chunks: Buffer[] = [];
    let size = 0;
    if (method === "POST") {
      for await (const item of incoming) {
        if (!Buffer.isBuffer(item)) throw new TypeError("Unexpected request chunk");
        size += item.length;
        if (size > 64 * 1024) {
          outgoing.writeHead(413).end();
          return;
        }
        chunks.push(item);
      }
    }
    const request = new Request(url, {
      method,
      headers,
      signal: abort.signal,
      ...(method === "POST" ? { body: Buffer.concat(chunks) } : {}),
    });
    const response = await handler.fetch(request);
    outgoing.writeHead(response.status, Object.fromEntries(response.headers));
    if (response.body) await pipeline(Readable.from(response.body), outgoing);
    else outgoing.end();
  } catch {
    // Avoid logging request content and untrusted exception text.
    if (!outgoing.headersSent) outgoing.writeHead(500).end();
    else outgoing.destroy();
  }
}

export async function startLocal(port = 0): Promise<LocalServer> {
  const handler = createEdgeHandler();
  let authority = "";
  const server = createServer((incoming, outgoing) => {
    void handle(handler, incoming, outgoing, authority);
  });
  server.requestTimeout = 15_000;
  server.headersTimeout = 5_000;
  try {
    const listening = once(server, "listening");
    server.listen(port, "127.0.0.1");
    await listening;
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("Missing listen address");
    authority = "127.0.0.1:" + address.port;
  } catch (error) {
    await handler.close();
    server.close();
    throw error;
  }
  return {
    endpoint: new URL("http://" + authority + "/mcp"),
    async close() {
      await handler.close();
      const closed = once(server, "close");
      server.close();
      server.closeAllConnections();
      await closed;
    },
  };
}

if (import.meta.main) {
  const port = Number(process.env.PORT ?? "8080");
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw new Error("Invalid PORT");
  const server = await startLocal(port);
  console.log(server.endpoint.href);
  const shutdown = (): void => {
    void server.close().catch(() => {
      process.exitCode = 1;
    });
  };
  process.once("SIGTERM", shutdown);
  process.once("SIGINT", shutdown);
}
