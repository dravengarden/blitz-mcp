// An MCP server with one tool. Add as many SDK functions as you like: the tool
// listing stays the same size, and the model fetches declarations on demand.
import { createServer } from "blitz-mcp";
import { CodeAct, NamespaceRegistry, readMethod, registerCodeActTool } from "blitz-mcp/codeact";
import { serveStdio } from "blitz-mcp/stdio";
import { z } from "zod";

// Synthetic data. Replace the handler with your database or API call.
const orders = Array.from({ length: 500 }, (_, i) => ({
  id: i + 1,
  region: ["north", "south", "west"][i % 3],
  cents: 1000 + ((i * 37) % 900),
}));

const registry = new NamespaceRegistry({
  root: "shop",
  namespaces: {
    orders: {
      description: "Customer orders",
      methods: {
        list: readMethod({
          effect: "read",
          summary: "List orders, oldest first",
          input: z.object({ region: z.enum(["north", "south", "west"]).optional() }),
          output: z.array(z.object({ id: z.number(), region: z.string(), cents: z.number() })),
          example: 'return (await shop.orders.list({ region: "north" })).length',
          handler: ({ region }) => orders.filter((o) => !region || o.region === region),
        }),
      },
    },
  },
});

const codeact = new CodeAct({ registry, overflow: { mode: "inline_bounded" } });

serveStdio(() => {
  const server = createServer({ name: "example.test/shop", version: "1.0.0" });
  registerCodeActTool(server, "shop_read", codeact, {
    description: 'Query shop data with a TypeScript program. Start with {"help":"index"}.',
    resolve: () => ({ context: undefined, principal: "local" }),
  });
  return server;
});
