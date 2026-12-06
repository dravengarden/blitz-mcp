import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import { serveStdio } from "@modelcontextprotocol/server/stdio";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { z } from "zod";
import {
  createServer,
  createHttpHandler,
  registerTypedTool,
  resourceUri,
  taskId,
  PROTOCOL_VERSION,
} from "blitz-mcp";
import { createClient, connectClient } from "blitz-mcp/client";
import {
  registerStaticResource,
  attachOverflowStore,
  MemoryOverflowStore,
  overflowMiddleware,
} from "blitz-mcp/resources";
import {
  attachSkills,
  MemorySkillProvider,
  SKILLS_EXTENSION,
  VerifiedSkills,
} from "blitz-mcp/skills";
import {
  installOrderedToolCatalog,
  serverCard,
  aiCatalog,
  discoveryResponse,
} from "blitz-mcp/discovery";
import {
  ContinuationCodec,
  formRequest,
  requireInput,
  acceptedContent,
  registerElicitation,
} from "blitz-mcp/mrtr";
import {
  attachTasks,
  MemoryTaskStore,
  TaskManager,
  startTask,
  TaskClient,
  TASKS_EXTENSION,
} from "blitz-mcp/tasks";
import {
  appResource,
  appResult,
  registerAppResource,
  uiToolMeta,
  UI_EXTENSION,
} from "blitz-mcp/ui";
import { serveHttp } from "./http.mjs";

const info = { name: "example.test/blitz-interop", version: "2.0.0" };
const uri = resourceUri("mem://samples/notes.txt");
const entrypoint = "skill://demo/SKILL.md";
const provider = new MemorySkillProvider({
  demo: {
    "SKILL.md": { text: "---\nname: demo\ndescription: Sample notes\n---\n# Demo\n" },
    "notes.txt": { text: "Sample notes" },
  },
});
const echoSchema = z.object({ text: z.string() });
const confirmationSchema = z.object({ approved: z.boolean() });
const principal = () => "synthetic";
const overflow = new MemoryOverflowStore();
const tasks = new TaskManager(new MemoryTaskStore());
const codec = new ContinuationCodec({
  key: randomBytes(32),
  ttlMs: 60000,
  principal,
  payloadSchema: z.object({}),
});
const app = appResource(
  resourceUri("ui://samples/report.html"),
  "<html><body>Sample report</body></html>",
  {
    connectDomains: [],
    resourceDomains: [],
    frameDomains: [],
    baseUriDomains: [],
  },
);

function factory() {
  const server = createServer(info, {
    capabilities: { resources: { subscribe: true, listChanged: true } },
    requestState: { verify: codec.verify },
  });
  const echo = registerTypedTool(
    server,
    "echo",
    {
      description: "Echo a synthetic message.",
      inputSchema: echoSchema,
      outputSchema: echoSchema,
    },
    (args) => args,
  );
  const large = server.registerTool(
    "overflow",
    { inputSchema: z.object({ text: z.string().optional() }) },
    overflowMiddleware(
      () => ({ content: [], structuredContent: { text: "Sample report. ".repeat(256) } }),
      overflow,
      principal,
      { thresholdBytes: 1024, ttlMs: 60000, cacheScope: "private" },
    ),
  );
  const ui = server.registerTool(
    "app",
    { inputSchema: z.object({}), _meta: uiToolMeta(app.uri) },
    () => appResult({ count: 1 }, "One sample record.", 256),
  );
  const confirm = server.registerTool(
    "confirm",
    { inputSchema: z.object({}) },
    async (_args, ctx) => {
      if ((await codec.resume(ctx, "confirm")) === undefined) {
        return requireInput(await codec.mint(ctx, "confirm", {}), {
          choice: formRequest("Confirm sample?", confirmationSchema),
        });
      }
      const response = acceptedContent(ctx.mcpReq.inputResponses, "choice", confirmationSchema);
      return appResult({ confirmed: response?.approved === true }, "Synthetic confirmation.", 256);
    },
  );
  const background = server.registerTool(
    "start_task",
    { inputSchema: z.object({}) },
    (_args, ctx) => startTask(tasks, ctx, principal, { ttlMs: 60000, pollIntervalMs: 1000 }),
  );
  installOrderedToolCatalog(
    server,
    [
      { name: "echo", registration: echo },
      { name: "overflow", registration: large },
      { name: "app", registration: ui },
      { name: "confirm", registration: confirm },
      { name: "start_task", registration: background },
    ],
    65536,
  );
  registerStaticResource(
    server,
    "Notes",
    uri,
    { text: "Sample notes" },
    {
      root: resourceUri("mem://samples/"),
      maxBytes: 1024,
      cacheHint: { ttlMs: 1000, cacheScope: "public" },
      metadata: { mimeType: "text/plain" },
    },
  );
  attachOverflowStore(server, overflow, overflow.root, principal);
  registerAppResource(server, "report", app);
  attachSkills(server, { providers: [provider], directoryRead: true });
  attachTasks(server, tasks, principal);
  return server;
}
const card = serverCard({
  name: info.name,
  version: info.version,
  description: "Synthetic interop server",
  remotes: [
    {
      type: "streamable-http",
      url: "https://example.test/mcp",
      supportedProtocolVersions: [PROTOCOL_VERSION],
    },
  ],
});
const catalog = aiCatalog([
  {
    identifier: "urn:air:example.test:mcp:blitz",
    type: "application/mcp-server-card+json",
    data: card,
  },
]);

async function serve(transport, port) {
  if (transport === "stdio") {
    serveStdio(factory, { legacy: "reject" });
    return;
  }
  if (transport !== "http" || !Number.isSafeInteger(port) || port < 0 || port > 65535)
    throw new TypeError("Expected HTTP loopback port");
  const handler = createHttpHandler(factory, {
    subscriptionPolicy: () => ({ resourcesListChanged: true, resourceSubscriptions: [uri] }),
  });
  const serving = await serveHttp(handler, port, (request) => {
    const path = new URL(request.url).pathname;
    if (path === "/mcp/server-card") return discoveryResponse(card);
    if (path === "/.well-known/ai-catalog.json") return discoveryResponse(catalog);
    return new Response(null, { status: 404 });
  });
  process.stdout.write(
    JSON.stringify({ endpoint: serving.endpoint.href, protocolVersion: PROTOCOL_VERSION }) + "\n",
  );
  try {
    await new Promise((resolve) => {
      process.once("SIGINT", resolve);
      process.once("SIGTERM", resolve);
    });
  } finally {
    await serving.close();
  }
}
function transportFor(options) {
  if (options.transport === "stdio") {
    const command = options.command ?? process.execPath;
    const args = options.args ?? [
      fileURLToPath(new URL("./interop", import.meta.url)),
      "server",
      "--stdio",
    ];
    return new StdioClientTransport({ command, args });
  }
  if (options.transport === "http")
    return new StreamableHTTPClientTransport(new URL(options.endpoint), {
      protocolVersion: PROTOCOL_VERSION,
    });
  throw new TypeError("Expected HTTP or STDIO transport");
}
const complete = (result) => ({ ...result, resultType: "complete" });
async function probe(options) {
  const capabilities = {
    extensions: { [SKILLS_EXTENSION]: {}, [TASKS_EXTENSION]: {}, [UI_EXTENSION]: {} },
  };
  const transport = transportFor(options);
  const method = options.method;
  const args =
    options.params !== undefined
      ? z.record(z.string(), z.unknown()).parse(JSON.parse(options.params))
      : {};
  const tool = typeof args.name === "string" ? args.name : (options.tool ?? "echo");
  const needsTasks =
    method?.startsWith("tasks/") || (method === "tools/call" && tool === "start_task");
  const taskClient = needsTasks
    ? await TaskClient.connect(info, transport, { capabilities })
    : undefined;
  const client = taskClient?.client ?? createClient(info, { capabilities });
  if (taskClient === undefined) {
    // This is a deterministic synthetic fixture, never a real host approval.
    registerElicitation(client, { form: true, url: true }, () => ({
      action: "accept",
      content: { approved: true },
    }));
    await connectClient(client, transport);
  }
  const target = options.uri ?? entrypoint;
  try {
    let result;
    switch (method) {
      case "tools/call": {
        const params =
          options.params !== undefined
            ? args
            : { name: tool, arguments: { text: options.text ?? "hello" } };
        if (taskClient) result = await taskClient.call(params);
        else result = complete(await client.callTool(params));
        break;
      }
      case "tools/list":
        result = complete(await client.listTools());
        break;
      case "server/discover":
        result = complete(await client.discover());
        break;
      case "resources/list":
        result = complete(await client.listResources());
        break;
      case "resources/read":
        result = complete(await client.readResource({ uri: target }));
        break;
      case "skills/list":
      case "skills/get":
      case "resources/directory/read":
        result = complete(
          await client.request(
            { method, params: method === "skills/list" ? {} : { uri: target } },
            z.looseObject({}),
          ),
        );
        break;
      case "tasks/get":
        result = await taskClient.get(taskId(target));
        break;
      case "tasks/cancel":
        await taskClient.cancel(taskId(target));
        result = { resultType: "complete" };
        break;
      case "tasks/update":
        await taskClient.update(taskId(args.taskId ?? target), args.inputResponses);
        result = { resultType: "complete" };
        break;
      case undefined: {
        // Aggregate smoke mode for simple manual use.
        const tools = await client.listTools();
        const echo = await client.callTool({
          name: "echo",
          arguments: { text: "Sample interop message." },
        });
        if (
          echo.isError ||
          echoSchema.parse(echo.structuredContent).text !== "Sample interop message."
        )
          throw new Error("Echo failed");
        const resource = await client.readResource({ uri });
        const skills = new VerifiedSkills(client);
        const skillEntries = skills.supported ? await skills.list() : [];
        for (const skill of skillEntries) await skills.read(skill);
        result = {
          protocolVersion: client.getNegotiatedProtocolVersion(),
          tools: tools.tools.map((item) => item.name),
          echo: echo.structuredContent,
          resource: resource.contents,
          skills: skillEntries.map((skill) => skill.uri),
        };
        break;
      }
      default:
        throw new TypeError("Unsupported interop method");
    }
    process.stdout.write(JSON.stringify(result) + "\n");
  } finally {
    await client.close();
  }
}
function flags(args) {
  const result = {};
  const allowed = new Set([
    "mode",
    "transport",
    "addr",
    "endpoint",
    "method",
    "tool",
    "text",
    "params",
    "uri",
    "preview",
  ]);
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    const match = /^--?([a-z]+)(?:=(.*))?$/su.exec(arg);
    if (!match || !allowed.has(match[1])) throw new TypeError("Unknown flag");
    const key = match[1];
    const value = match[2] ?? (key === "preview" ? "true" : args[++i]);
    if (value === undefined) throw new TypeError("Missing flag value");
    result[key] = value;
  }
  return result;
}
const [mode, ...args] = process.argv.slice(2);
try {
  if (mode === "server" || mode === "serve") {
    if (args[0] === "--stdio" && args.length === 1) await serve("stdio");
    else
      await serve(
        "http",
        args.length === 0 || args[0] === "--http"
          ? 0
          : args[0] === "--port" && args.length === 2
            ? Number(args[1])
            : Number.NaN,
      );
  } else if (mode === "client" || mode === "probe") {
    if (args[0] === "--stdio" && args[1])
      await probe({ transport: "stdio", command: args[1], args: args.slice(2) });
    else if (args.length === 1) await probe({ transport: "http", endpoint: args[0] });
    else throw new TypeError("Expected an MCP endpoint");
  } else {
    // Same flags and fixture vocabulary as the cross-language interop tools.
    const options = flags([mode, ...args].filter(Boolean));
    if (options.preview === "true")
      throw new TypeError("Draft projections are tested offline, not served by SDK 2.4");
    if ((options.mode ?? "server") === "server") {
      const match = /^127\.0\.0\.1:(\d+)$/u.exec(options.addr ?? "127.0.0.1:8080");
      if (options.transport === "http" && !match) throw new TypeError("Expected loopback address");
      await serve(options.transport ?? "stdio", Number(match?.[1] ?? 0));
    } else if (options.mode === "client") {
      await probe({
        ...options,
        transport: options.transport ?? "stdio",
        endpoint: options.endpoint ?? "http://127.0.0.1:8080/mcp",
        method: options.method ?? "tools/call",
      });
    } else throw new TypeError("Unknown interop mode");
  }
} catch {
  process.stderr.write(
    "Interop failed. Use server [--stdio | --port PORT], client URL, client --stdio COMMAND [ARGS...], or -mode=client/server -transport=http/stdio -method=METHOD. Draft projections are offline only.\n",
  );
  process.exitCode = 1;
}
