// Plays the model's part, without a model: read the help, run a program, make a typo.
import assert from "node:assert/strict";
import { connectStdio } from "blitz-mcp/stdio";

const client = await connectStdio(
  { command: process.execPath, args: [new URL("server.mjs", import.meta.url).pathname] },
  { name: "example.test/client", version: "1.0.0" },
);
const call = async (args) => {
  const { structuredContent } = await client.callTool({ name: "shop_read", arguments: args });
  return structuredContent;
};

try {
  const { tools } = await client.listTools();
  assert.equal(tools.length, 1);
  console.log(`tools/list: ${tools.length} tool, ${JSON.stringify(tools).length} bytes\n`);

  console.log((await call({ help: "orders" })).text, "\n");

  const code = `
const totals: Record<string, number> = {};
for (const { region, cents } of await shop.orders.list())
  totals[region] = (totals[region] ?? 0) + cents;
return totals;`;
  const { result } = await call({ code });
  console.log("program result:", JSON.stringify(result));
  const all = await call({ code: "return await shop.orders.list()" });
  console.log(`bytes the model did not read: ${JSON.stringify(all.result).length}\n`);
  assert.deepEqual(Object.keys(result).sort(), ["north", "south", "west"]);

  const { error } = await call({ code: 'return await shop.orders.list({ regoin: "north" })' });
  console.log("typo:", JSON.stringify(error, null, 2));
  assert.equal(error.hint, "Did you mean `region`?");
} finally {
  await client.close();
}
