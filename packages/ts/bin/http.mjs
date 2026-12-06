import { createServer } from "node:http";
import { once } from "node:events";
import { Readable } from "node:stream";

/** Fetch-shaped handlers over a loopback-only HTTP server for local interop. */
export async function serveHttp(handler, port = 0, sideRoute) {
  const server = createServer(async (incoming, outgoing) => {
    const abort = new AbortController();
    outgoing.on("close", () => abort.abort());
    try {
      const method = incoming.method ?? "GET";
      const url = new URL(incoming.url ?? "/", "http://127.0.0.1");
      const headers = new Headers();
      for (let i = 0; i < incoming.rawHeaders.length; i += 2) {
        headers.append(incoming.rawHeaders[i], incoming.rawHeaders[i + 1]);
      }
      const body = [];
      let length = 0;
      if (method === "POST") {
        for await (const chunk of incoming) {
          length += chunk.length;
          if (length > 4 * 1024 * 1024) {
            outgoing.writeHead(413).end();
            return;
          }
          body.push(chunk);
        }
      }
      const request = new Request(url, {
        method,
        headers,
        signal: abort.signal,
        ...(method === "POST" ? { body: Buffer.concat(body) } : {}),
      });
      const response =
        url.pathname === "/mcp"
          ? await handler.fetch(request)
          : ((await sideRoute?.(request)) ?? new Response(null, { status: 404 }));
      outgoing.writeHead(response.status, Object.fromEntries(response.headers));
      if (response.body) {
        const stream = Readable.fromWeb(response.body);
        stream.on("error", () => outgoing.destroy());
        outgoing.on("close", () => stream.destroy());
        stream.pipe(outgoing);
      } else outgoing.end();
    } catch {
      // Never echo request bodies or raw exception messages.
      if (!outgoing.headersSent) outgoing.writeHead(500).end();
      else outgoing.destroy();
    }
  });
  server.listen(port, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (address === null || typeof address === "string") throw new Error("Missing HTTP address");
  return {
    endpoint: new URL(`http://127.0.0.1:${address.port}/mcp`),
    async close() {
      await handler.close();
      const closed = once(server, "close");
      server.close();
      server.closeAllConnections();
      await closed;
    },
  };
}
