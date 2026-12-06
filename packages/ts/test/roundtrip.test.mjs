import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import { serveStdio } from "@modelcontextprotocol/server/stdio";
import {
  InMemoryTransport,
  StreamableHTTPClientTransport,
  specTypeSchemas,
  withInputRequired,
} from "@modelcontextprotocol/client";
import { z } from "zod";
import {
  createServer,
  createHttpHandler,
  inputSchema,
  outputSchema,
  registerTypedTool,
  resourceUri,
  taskId,
  PROTOCOL_VERSION,
} from "blitz-mcp";
import {
  createClient,
  connectClient,
  connectHttp,
  readLinkedResource,
  resourceLinks,
  listen,
} from "blitz-mcp/client";
import {
  attachSkills,
  MemorySkillProvider,
  VerifiedSkills,
  memorySkillFiles,
  loadSkillProvider,
  SKILLS_EXTENSION,
  buildSkillManifest,
} from "blitz-mcp/skills";
import {
  registerStaticResource,
  registerTemplateResource,
  UriTemplate,
  MemoryOverflowStore,
  attachOverflowStore,
  overflowMiddleware,
} from "blitz-mcp/resources";
import {
  ContinuationCodec,
  formRequest,
  urlRequest,
  requireInput,
  acceptedContent,
  registerElicitation,
} from "blitz-mcp/mrtr";
import {
  attachTasks,
  TaskManager,
  MemoryTaskStore,
  SqliteTaskStore,
  TaskClient,
  startTask,
} from "blitz-mcp/tasks";
import { observe, traceMeta } from "blitz-mcp/observability";
import {
  appResource,
  appResult,
  registerAppResource,
  uiToolMeta,
  UI_EXTENSION,
} from "blitz-mcp/ui";
import {
  installOrderedToolCatalog,
  serverCard,
  aiCatalog,
  registryServer,
  serverCardUrl,
  fetchServerCard,
  discoveryResponse,
} from "blitz-mcp/discovery";
import { serveHttp } from "../bin/http.mjs";

const info = { name: "example.test/sample", version: "2.0.0" };
const clientInfo = { name: "example.test/client", version: "2.0.0" };
const principal = () => "sample-context";
const sampleMarkdown =
  "---\nname: sample-notes\ndescription: Summarize sample notes.\n---\n# Sample\n";
const sampleFiles = {
  "SKILL.md": { text: sampleMarkdown },
  "references/guide.md": { text: "Match the heading.\n" },
};
const reports = resourceUri("mem://samples/reports");
const reportUri = resourceUri(reports + "/quarterly.txt");
const uiUri = resourceUri("ui://samples/report.html");
const trace = {
  traceparent: "00-11111111111111111111111111111111-2222222222222222-01",
  baggage: "sample.region=test",
};

function fixture() {
  const provider = new MemorySkillProvider({ "samples/sample-notes": sampleFiles });
  const overflow = new MemoryOverflowStore();
  const manager = new TaskManager(new MemoryTaskStore());
  const telemetry = [];
  const codec = new ContinuationCodec({
    key: randomBytes(32),
    ttlMs: 60000,
    principal,
    payloadSchema: z.object({ title: z.string() }),
  });
  const choice = z.object({ title: z.string() });
  const factory = () => {
    const server = createServer(info, {
      capabilities: {
        tools: { listChanged: true },
        resources: { listChanged: true, subscribe: true },
      },
      requestState: { verify: codec.verify },
      cacheHints: { "server/discover": { ttlMs: 1000, cacheScope: "public" } },
    });
    registerTypedTool(
      server,
      "echo",
      {
        inputSchema: inputSchema({ message: z.string() }),
        outputSchema: outputSchema(z.object({ message: z.string() })),
      },
      observe(
        {
          record: (observation) => {
            telemetry.push(observation);
          },
        },
        (args, ctx) => {
          assert.equal(ctx.mcpReq._meta?.traceparent, trace.traceparent);
          return { message: args.message };
        },
        { toolName: "echo" },
      ),
    );
    registerStaticResource(
      server,
      "report",
      reportUri,
      { text: "Sample report." },
      {
        root: reports,
        maxBytes: 64,
        cacheHint: { ttlMs: 60000, cacheScope: "private" },
      },
    );
    registerTemplateResource(
      server,
      "report-page",
      new UriTemplate("mem://samples/reports/{file}{?start,limit}"),
      {
        root: reports,
        maxBytes: 256,
      },
      (vars) => ({ text: `Page ${vars.start} of ${vars.file}` }),
    );
    attachSkills(server, {
      providers: [provider],
      directoryRead: true,
      cacheHint: { ttlMs: 1000, cacheScope: "public" },
      filter: () => true,
    });
    attachOverflowStore(server, overflow, overflow.root, principal);
    server.registerTool(
      "large",
      { inputSchema: z.object({}) },
      overflowMiddleware(
        () => ({ content: [{ type: "text", text: "Sample report. ".repeat(80) }] }),
        overflow,
        principal,
        { thresholdBytes: 128, ttlMs: 60000, cacheScope: "private" },
      ),
    );
    server.registerTool(
      "choose",
      { inputSchema: z.object({ title: z.string() }) },
      async (args, ctx) => {
        const previous = await codec.resume(ctx, "choose");
        if (previous === undefined) {
          return requireInput(await codec.mint(ctx, "choose", args), {
            choice: formRequest("Choose a report title.", choice),
          });
        }
        const picked = acceptedContent(ctx.mcpReq.inputResponses, "choice", choice);
        return { content: [{ type: "text", text: picked?.title ?? "Declined." }] };
      },
    );
    server.registerTool("review", { inputSchema: z.object({}) }, async (_args, ctx) => {
      const previous = await codec.resume(ctx, "review");
      if (previous === undefined) {
        return requireInput(await codec.mint(ctx, "review", { title: "Sample" }), {
          review: urlRequest("Review sample.", "https://example.test/review"),
        });
      }
      return {
        content: [
          {
            type: "text",
            text:
              ctx.mcpReq.inputResponses?.review?.action === "accept" ? "Accepted." : "Declined.",
          },
        ],
      };
    });
    const resource = appResource(uiUri, "<!doctype html><html><body>Sample report.</body></html>", {
      connectDomains: [],
    });
    registerAppResource(server, "report-app", resource);
    server.registerTool("app", { inputSchema: z.object({}), _meta: uiToolMeta(resource.uri) }, () =>
      appResult({ count: 1 }, "One record.", 64),
    );
    attachTasks(server, manager, principal);
    server.registerTool("background", { inputSchema: z.object({}) }, (_args, ctx) =>
      startTask(manager, ctx, principal, { ttlMs: 60000, pollIntervalMs: 0 }),
    );
    return server;
  };
  return { factory, manager, telemetry };
}

test(
  "SDK in-process modern core, skills, resources, MRTR, UI and telemetry",
  { timeout: 15000 },
  async (t) => {
    const { factory, telemetry } = fixture();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveStdio(factory, { transport: serverTransport, legacy: "reject" });
    const client = createClient(clientInfo, {
      capabilities: { extensions: { [SKILLS_EXTENSION]: {}, [UI_EXTENSION]: {} } },
    });
    registerElicitation(client, { form: true, url: true }, (params) => {
      if (params.mode === "url") {
        assert.equal(params.url, "https://example.test/review");
        return { action: "accept" };
      }
      return { action: "accept", content: { title: "Sample chosen title" } };
    });
    t.after(async () => {
      await client.close();
      await server.close();
    });
    await connectClient(client, clientTransport);
    assert.equal(client.getNegotiatedProtocolVersion(), PROTOCOL_VERSION);
    assert.deepEqual(client.getDiscoverResult().supportedVersions, [PROTOCOL_VERSION]);
    const list = await client.listTools();
    assert.ok(list.tools.some((tool) => tool.name === "echo"));
    const echo = await client.callTool({
      name: "echo",
      arguments: { message: "Sample." },
      _meta: traceMeta(trace),
    });
    assert.deepEqual(echo.structuredContent, { message: "Sample." });
    assert.equal(telemetry.length, 1);
    assert.deepEqual(telemetry[0].attributes, {
      "mcp.method.name": "tools/call",
      "gen_ai.operation.name": "execute_tool",
      "gen_ai.tool.name": "other",
      "blitz.outcome": "ok",
    });
    const staticRead = await client.readResource({ uri: reportUri });
    assert.equal(staticRead.contents[0].text, "Sample report.");
    assert.equal(staticRead.cacheScope, "private");
    const page = await client.readResource({ uri: reportUri + "?start=1&limit=2" });
    assert.equal(page.contents[0].text, "Page 1 of quarterly.txt");
    const large = await client.callTool({ name: "large" });
    const links = resourceLinks(large);
    assert.equal(links.length, 1);
    const full = await readLinkedResource(client, links[0]);
    assert.equal(JSON.parse(full.contents[0].text).content[0].text.length, 1200);
    const invalidations = [];
    const skills = new VerifiedSkills(client, {
      onInvalidation: (_uri, reason) => {
        invalidations.push(reason);
      },
    });
    const entries = await skills.list();
    assert.equal(entries.length, 1);
    const entry = await skills.get(entries[0].uri);
    assert.deepEqual(entry, entries[0]);
    const file = await skills.read(entry);
    assert.equal(file.verified, true);
    assert.equal(file.text, sampleMarkdown);
    assert.equal(
      (await skills.readDirectory(resourceUri("skill://samples/sample-notes"))).length,
      2,
    );
    await assert.rejects(
      skills.read(entry, resourceUri("skill://samples/sample-notes/missing.md")),
      /unlisted_file/,
    );
    assert.deepEqual(invalidations, ["unlisted_file"]);
    assert.equal(
      (await client.callTool({ name: "choose", arguments: { title: "Sample" } })).content[0].text,
      "Sample chosen title",
    );
    assert.equal((await client.callTool({ name: "review" })).content[0].text, "Accepted.");
    const app = await client.callTool({ name: "app" });
    assert.deepEqual(app.structuredContent, { count: 1 });
    const appHtml = await client.readResource({ uri: uiUri });
    assert.equal(appHtml.contents[0].mimeType, "text/html;profile=mcp-app");
    assert.deepEqual(appHtml.contents[0]._meta.ui.csp, { connectDomains: [] });
  },
);

test(
  "HTTP stateless strict discovery, routing, cache, subscriptions and durable task RPC",
  { timeout: 20000 },
  async (t) => {
    const { factory, manager } = fixture();
    const handler = createHttpHandler(factory, {
      subscriptionPolicy: () => ({ resourceSubscriptions: [reportUri] }),
    });
    const serving = await serveHttp(handler);
    t.after(() => serving.close());
    const seen = [];
    const fetcher = async (url, init) => {
      if (init?.method === "POST")
        seen.push({ headers: new Headers(init.headers), body: JSON.parse(init.body) });
      return fetch(url, init);
    };
    const client = await connectHttp(
      serving.endpoint,
      clientInfo,
      { capabilities: { extensions: { [SKILLS_EXTENSION]: {} } } },
      { fetch: fetcher },
    );
    t.after(() => client.close());
    assert.equal(client.getNegotiatedProtocolVersion(), PROTOCOL_VERSION);
    const first = await client.readResource({ uri: reportUri });
    const second = await client.readResource({ uri: reportUri });
    assert.deepEqual(first, second);
    assert.equal(seen.filter((item) => item.body.method === "resources/read").length, 1);
    const read = seen.find((item) => item.body.method === "resources/read");
    assert.equal(read.headers.get("Mcp-Method"), "resources/read");
    assert.equal(read.headers.get("Mcp-Name"), reportUri);
    assert.equal(read.headers.get("Mcp-Protocol-Version"), PROTOCOL_VERSION);
    assert.ok(
      seen.every(
        (item) => !item.headers.has("Mcp-Session-Id") && item.body.method !== "initialize",
      ),
    );
    const observed = Promise.withResolvers();
    client.setNotificationHandler("notifications/resources/updated", (message) =>
      observed.resolve(message),
    );
    const subscription = await listen(client, {
      resourceSubscriptions: [reportUri, "mem://samples/reports/other.txt"],
      promptsListChanged: true,
    });
    assert.deepEqual(subscription.honoredFilter, { resourceSubscriptions: [reportUri] });
    handler.notify.resourceUpdated("mem://samples/reports/other.txt");
    handler.notify.resourceUpdated(reportUri);
    const notification = await observed.promise;
    assert.equal(notification.params.uri, reportUri);
    await subscription.close();

    const taskClient = await TaskClient.connect(
      clientInfo,
      new StreamableHTTPClientTransport(serving.endpoint),
    );
    t.after(() => taskClient.close());
    const created = await taskClient.call({ name: "background" });
    assert.equal(created.resultType, "task");
    assert.equal(created.status, "working");
    const id = created.taskId;
    await assert.rejects(manager.get(id, "other-context"), /Task not found/);
    const requests = {
      choice: {
        method: "elicitation/create",
        params: {
          mode: "form",
          message: "Choose.",
          requestedSchema: {
            type: "object",
            properties: { title: { type: "string" } },
            required: ["title"],
          },
        },
      },
    };
    await manager.requestInput(id, principal(), requests);
    assert.equal((await taskClient.get(id)).status, "input_required");
    await assert.rejects(
      taskClient.update(id, { choice: { action: "accept", content: {} } }),
      /Invalid task input response/,
    );
    assert.equal((await taskClient.get(id)).status, "input_required");
    await taskClient.update(id, { choice: { action: "accept", content: { title: "Sample" } } });
    await taskClient.cancel(id);
    assert.equal((await manager.get(id, principal())).cancelRequested, true);
    await manager.complete(id, principal(), {
      resultType: "complete",
      content: [{ type: "text", text: "Completed." }],
    });
    assert.equal((await taskClient.poll(id)).status, "completed");
    await assert.rejects(
      manager.acknowledgeCancellation(id, principal()),
      /Invalid task transition/,
    );

    const unsupported = await fetch(serving.endpoint, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {} }),
    });
    assert.ok((await unsupported.json()).error);
    // Released handlers refuse preview capability advertisements.
    const preview = await fetch(serving.endpoint, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        "Mcp-Method": "server/discover",
        "Mcp-Protocol-Version": PROTOCOL_VERSION,
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "server/discover",
        params: {
          _meta: {
            "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {
              extensions: { "io.modelcontextprotocol/files": {} },
            },
          },
        },
      }),
    });
    assert.equal(preview.status, 400);
    assert.equal((await preview.json()).error.code, -32602);
  },
);

test("SQLite task persistence, cancellation, and terminal state", async () => {
  const folder = await mkdtemp(join(tmpdir(), "blitz-task-test-"));
  const path = join(folder, "tasks.db");
  let store = await SqliteTaskStore.open(path);
  try {
    const first = new TaskManager(store, { id: () => taskId("sample-task") });
    const created = await first.create("sample-context", { ttlMs: 60000 });
    const id = created.taskId;
    await first.cancel(id, "sample-context");
    store.close();
    store = await SqliteTaskStore.open(path);
    const second = new TaskManager(store);
    await second.acknowledgeCancellation(id, "sample-context");
    assert.equal((await second.get(id, "sample-context")).task.status, "cancelled");
    await assert.rejects(
      second.complete(id, "sample-context", { resultType: "complete", content: [] }),
      /Invalid task transition/,
    );
  } finally {
    store.close();
    await rm(folder, { recursive: true, force: true });
  }
});

test("embedded provider snapshot includes all nested files and refuses tampering", async () => {
  const docs = {
    "sample-notes/SKILL.md": sampleMarkdown,
    "sample-notes/assets/guide.md": "Sample guide.",
  };
  const provider = await loadSkillProvider(memorySkillFiles(docs));
  docs["sample-notes/assets/guide.md"] = "Changed.";
  const entry = buildSkillManifest("sample-notes", {
    "SKILL.md": { text: sampleMarkdown },
    "assets/guide.md": { text: "Sample guide." },
  });
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const server = serveStdio(
    () => {
      const instance = createServer(info);
      attachSkills(instance, { providers: [provider], directoryRead: true });
      return instance;
    },
    { legacy: "reject", transport: serverTransport },
  );
  const client = createClient(clientInfo, {
    capabilities: { extensions: { [SKILLS_EXTENSION]: {} } },
  });
  try {
    await connectClient(client, clientTransport);
    const skills = new VerifiedSkills(client);
    assert.deepEqual(await skills.list(), [entry]);
    const read = await skills.read(entry, resourceUri("skill://sample-notes/assets/guide.md"));
    assert.equal(read.text, "Sample guide.");
  } finally {
    await client.close();
    await server.close();
  }
});

test(
  "manual MRTR refuses mismatched application binding and unverifiable state",
  { timeout: 10000 },
  async (t) => {
    const { factory } = fixture();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveStdio(factory, { transport: serverTransport, legacy: "reject" });
    const client = createClient(clientInfo, {
      capabilities: { elicitation: { form: {}, url: {} } },
      inputRequired: { autoFulfill: false },
    });
    t.after(async () => {
      await client.close();
      await server.close();
    });
    await connectClient(client, clientTransport);
    const result = await client.request(
      {
        method: "tools/call",
        params: { name: "choose", arguments: { title: "Sample" } },
      },
      withInputRequired(specTypeSchemas.CallToolResult),
      { allowInputRequired: true },
    );
    assert.equal(result.resultType, "input_required");
    assert.equal(typeof result.requestState, "string");
    const wrong = await client.request(
      {
        method: "tools/call",
        params: { name: "review", requestState: result.requestState },
      },
      withInputRequired(specTypeSchemas.CallToolResult),
      { allowInputRequired: true },
    );
    assert.equal(wrong.isError, true);
    await assert.rejects(
      client.request(
        {
          method: "tools/call",
          params: {
            name: "choose",
            arguments: { title: "Sample" },
            requestState: "invalid-continuation",
          },
        },
        withInputRequired(specTypeSchemas.CallToolResult),
        { allowInputRequired: true },
      ),
      /Invalid or expired requestState/,
    );
  },
);

test("ordered SDK tool catalog and discovery documents", { timeout: 10000 }, async (t) => {
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const server = serveStdio(
    () => {
      const instance = createServer(info);
      const entries = ["zebra", "alpha"].map((name) => ({
        name,
        registration: instance.registerTool(name, { inputSchema: z.object({}) }, () => ({
          content: [],
        })),
      }));
      assert.throws(() => installOrderedToolCatalog(instance, entries, 1), /schema_budget/);
      installOrderedToolCatalog(instance, entries, 1024);
      return instance;
    },
    { legacy: "reject", transport: serverTransport },
  );
  const client = createClient(clientInfo);
  t.after(async () => {
    await client.close();
    await server.close();
  });
  await connectClient(client, clientTransport);
  assert.deepEqual(
    (await client.listTools()).tools.map((tool) => tool.name),
    ["alpha", "zebra"],
  );
  const endpoint = new URL("https://example.test/mcp");
  const card = serverCard({
    name: info.name,
    version: info.version,
    description: "Synthetic sample.",
    remotes: [
      {
        type: "streamable-http",
        url: endpoint.href,
        supportedProtocolVersions: [PROTOCOL_VERSION],
      },
    ],
  });
  assert.equal(serverCardUrl(endpoint).href, "https://example.test/mcp/server-card");
  const discoveredCard = await fetchServerCard(endpoint, async (url) => {
    assert.equal(url.href, "https://example.test/mcp/server-card");
    return discoveryResponse(card);
  });
  assert.deepEqual(discoveredCard, card);
  assert.equal(
    aiCatalog([
      {
        identifier: "urn:air:example.test:mcp:sample",
        type: "application/mcp-server-card+json",
        data: card,
      },
    ]).entries.length,
    1,
  );
  assert.equal(
    registryServer({
      name: info.name,
      version: info.version,
      description: "Synthetic sample.",
      remotes: [{ type: "streamable-http", url: endpoint.href }],
    }).version,
    info.version,
  );
});

test("RFC 6570 literal, prefix, query and exploded composite expansion", () => {
  const route = new UriTemplate("mem://samples/{value:3}{/parts*}{?fields*}");
  assert.equal(
    route.expand({ value: "abcdef", parts: ["one", "two"], fields: { x: "a b", y: "c" } }),
    "mem://samples/abc/one/two?x=a%20b&y=c",
  );
  const simple = new UriTemplate("mem://samples/{file}");
  assert.equal(simple.expand({ file: "sample #!" }), "mem://samples/sample%20%23%21");
  assert.deepEqual(simple.match("mem://samples/sample%20%23%21"), { file: "sample #!" });
  assert.throws(() => new UriTemplate("mem://samples/{file"));
});

test("preview exports are isolated from every stable subpath", async () => {
  const stable = [
    "blitz-mcp",
    "blitz-mcp/skills",
    "blitz-mcp/resources",
    "blitz-mcp/discovery",
    "blitz-mcp/mrtr",
    "blitz-mcp/tasks",
    "blitz-mcp/observability",
    "blitz-mcp/ui",
    "blitz-mcp/client",
  ];
  for (const path of stable) {
    const module = await import(path);
    assert.equal(module.PREVIEW_VERSION, undefined);
    assert.equal(module.negotiatePreview, undefined);
    assert.equal(module.uploadRequired, undefined);
  }
  assert.throws(
    () =>
      createServer(info, { capabilities: { extensions: { "io.modelcontextprotocol/files": {} } } }),
    /Experimental extensions/,
  );
  assert.throws(
    () =>
      createClient(clientInfo, {
        capabilities: { extensions: { "io.modelcontextprotocol/events": {} } },
      }),
    /Experimental extensions/,
  );
});
