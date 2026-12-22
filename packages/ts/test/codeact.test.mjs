import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { createServer } from "node:net";
import { test } from "node:test";
import { z } from "zod";
import * as core from "blitz-mcp";
import { connectHttp } from "blitz-mcp/client";
import {
  bwrapSandbox,
  CodeAct,
  CodeActError,
  codeActFailureSchema,
  NamespaceRegistry,
  prepareProgram,
  readMethod,
  registerCodeActTool,
  SubprocessRunner,
} from "blitz-mcp/codeact";
import { connectStdio } from "blitz-mcp/stdio";
import * as engine from "blitz-mcp/codeact/core";
import { attachOverflowStore, MemoryOverflowStore } from "blitz-mcp/resources";

const search = (handler = ({ query }) => ({ items: [query] })) =>
  readMethod({
    effect: "read",
    summary: "Search sample notes",
    input: z.object({
      query: z.string(),
      order: z.enum(["newest", "oldest"]).optional(),
      limit: z.number().int().min(1).max(100).default(20),
    }),
    output: z.object({ items: z.array(z.string()) }),
    example: 'return await sdk.notes.search({ query: "sample" })',
    handler,
  });
const count = readMethod({
  effect: "read",
  summary: "Count sample notes",
  input: z.object({}),
  output: z.object({ total: z.number() }),
  example: "return (await sdk.stats.count()).total",
  handler: () => ({ total: 3 }),
});
const registryOf = (notes = { search: search() }) =>
  new NamespaceRegistry({
    root: "sdk",
    namespaces: {
      stats: { description: "Sample statistics", methods: { count } },
      notes: { description: "Sample notes", methods: notes },
    },
  });
const registry = registryOf();
const make = (options = {}) =>
  new CodeAct({ registry, overflow: { mode: "inline_bounded" }, ...options });
const codeact = make();
const call = { context: undefined, principal: "synthetic-user" };
const run = (code, rest = {}, service = codeact) => service.run({ code, ...rest }, call);
const ok = async (code, rest, service) => {
  const outcome = await run(code, rest, service);
  assert.equal(outcome.ok, true, JSON.stringify(outcome));
  return outcome.value;
};
const fails = async (code, expected, rest, service) => {
  const outcome = await run(code, rest, service);
  assert.equal(outcome.ok, false, JSON.stringify(outcome));
  codeActFailureSchema.parse(outcome.error);
  assert.equal(outcome.error.code, expected, JSON.stringify(outcome.error));
  assert.doesNotMatch(JSON.stringify(outcome.error), /node:|\bat .*\(|\/dist\//u);
  return outcome.error;
};

test("default entrypoint does not expose the opt-in modules", () => {
  for (const name of ["CodeAct", "NamespaceRegistry", "DiscoveryCache", "codeact", "broker"])
    assert.equal(Object.hasOwn(core, name), false);
});

test("declarations are compact, valid TypeScript and independent of definition order", () => {
  const document = codeact.help("notes");
  assert.equal(
    document.text,
    [
      "declare namespace sdk.notes {",
      "  /** Search sample notes */",
      '  function search(input: { query: string; limit?: number /* int, 1..100, default 20 */; order?: "newest" | "oldest" }): Promise<{ items: string[] }>;',
      '  // return await sdk.notes.search({ query: "sample" })',
      "}",
    ].join("\n"),
  );
  stripTypeScriptTypes(codeact.help("notes,stats").text);
  const reordered = new NamespaceRegistry({
    root: "sdk",
    namespaces: {
      notes: { description: "Sample notes", methods: { search: search() } },
      stats: { description: "Sample statistics", methods: { count } },
    },
  });
  assert.equal(reordered.catalogDigest, registry.catalogDigest);
});

test("declarations degrade safely for unusual schemas", () => {
  const Node = z.object({
    get children() {
      return z.array(Node);
    },
  });
  const odd = new NamespaceRegistry({
    root: "sdk",
    namespaces: {
      odd: {
        description: "multi\nline */ text",
        methods: {
          get: readMethod({
            effect: "read",
            summary: "Close */ comment",
            input: z.object({
              "odd-key": z.string().describe("a */ b").optional(),
              pair: z.tuple([z.string(), z.number()]).optional(),
              map: z.record(z.string(), z.number()).optional(),
            }),
            output: z.union([Node, z.null(), z.array(z.enum(["a", "b"]))]),
            example: "return await sdk.odd.get()",
            handler: () => null,
          }),
        },
      },
    },
  });
  const text = odd.declarations("odd");
  stripTypeScriptTypes(text);
  assert.match(text, /get\(input\?: /u);
  assert.match(text, /\("a" \| "b"\)\[\]/u);
  assert.match(text, /map\?: Record<string, number>/u);
  assert.match(text, /"odd-key"\?: string \/\* a \* \/ b \*\//u);
});

test("catalog digest changes with a schema-only constraint", () => {
  const changed = readMethod({
    effect: "read",
    summary: "Count sample notes",
    input: z.object({}),
    output: z.object({ total: z.number().max(9) }),
    example: "return (await sdk.stats.count()).total",
    handler: () => ({ total: 3 }),
  });
  const other = new NamespaceRegistry({
    root: "sdk",
    namespaces: {
      stats: { description: "Sample statistics", methods: { count: changed } },
      notes: { description: "Sample notes", methods: { search: search() } },
    },
  });
  assert.notEqual(other.catalogDigest, registry.catalogDigest);
});

test("help supports index, batches and exact symbols", () => {
  const index = codeact.help();
  assert.deepEqual(index.topics, ["index"]);
  assert.match(index.text, /^notes\(search\): Sample notes$/mu);
  assert.doesNotMatch(index.text, /declare/u);
  assert.equal(index.catalog_digest, registry.catalogDigest);
  const batch = codeact.help("stats, notes,notes");
  assert.deepEqual(batch.topics, ["notes", "stats"]);
  assert.deepEqual(batch, codeact.help("notes,stats"));
  for (const symbol of ["notes.search", "sdk.notes.search"])
    assert.deepEqual(codeact.help(symbol).topics, ["notes.search"]);
  const unknown = codeact.help("notes,stat");
  assert.equal(unknown.ok, false);
  assert.deepEqual(unknown.error.valid_options, ["index", "notes", "stats"]);
  assert.equal(unknown.error.hint, "Did you mean `stats`?");
  assert.equal(codeact.help("notes.__proto__").error.code, "unknown_topic");
});

test("write methods and invalid registrations are refused", () => {
  const definition = {
    summary: "Send",
    input: z.object({}),
    output: z.null(),
    example: "return await sdk.notes.send()",
    handler: () => null,
  };
  for (const effect of ["write", undefined])
    assert.throws(() => readMethod({ ...definition, effect }), /only accept read/u);
  const forged = { ...readMethod({ ...definition, effect: "read" }), effect: "write" };
  assert.throws(() => registryOf({ send: forged }), /only accept read/u);
  for (const example of ["return 1", "return await sdk.notes.send(", "await sdk.notes.send()\n1"])
    assert.throws(
      () => registryOf({ send: readMethod({ ...definition, effect: "read", example }) }),
      /Invalid canonical example/u,
    );
  for (const name of ["then", "constructor", "delete", "a.b"])
    assert.throws(
      () => registryOf({ [name]: readMethod({ ...definition, effect: "read" }) }),
      /Invalid CodeAct SDK name/u,
    );
});

test("TypeScript programs run with concurrent calls", async () => {
  assert.deepEqual(
    await ok(`
      type Row = { items: string[] };
      const rows: Row[] = await Promise.all(["a", "b"].map((query) => sdk.notes.search({ query })));
      const total = (await sdk.stats.count()).total as number;
      return { items: rows.flatMap((row) => row.items), total }; // trailing comment`),
    { items: ["a", "b"], total: 3 },
  );
  assert.equal(await ok("return 1", { language: "js" }), 1);
  assert.equal(await ok("await sdk.stats.count()"), null);
  assert.equal(await ok('return "\u{1f600}".slice(0, 1)'), "�");
});

test("validation reports precise syntax errors", async () => {
  assert.match(
    (await fails("const a = 1;\nlet b = = 2", "syntax_error", { language: "js" })).message,
    /line 2/u,
  );
  assert.match(
    (await fails("const a: number = 1; return a", "syntax_error", { language: "js" })).hint,
    /language to "ts"/u,
  );
  await fails("const x: = 1", "syntax_error");
  await fails("enum A { B }", "unsupported_syntax");
  for (const language of ["ts", "js"]) {
    await fails("}); (async () => {", "syntax_error", { language });
    await fails("} {", "syntax_error", { language });
  }
});

test("validation rejects host access but not literals, comments or properties", async () => {
  for (const code of [
    'import fs from "node:fs"',
    'await import("node:fs")',
    'require("fs")',
    "return process.env",
    'return eval("1")',
    "return globalThis",
    "console.log(1)",
    "return [].constructor",
    "return `${process.env}`",
    "return pr\\u006fcess",
    'const text = "\u{1f600}\u{1f600}"; return process',
  ])
    for (const language of ["ts", "js"]) await fails(code, "forbidden_syntax", { language });
  const allowed = prepareProgram(
    {
      language: "js",
      code: `// process
        const row = { process: "require('fs')", re: /eval("x")/u, t: \`import \${1 + 1} fetch\` };
        return row.process;`,
    },
    registry,
  );
  assert.equal(allowed.ok, true, JSON.stringify(allowed));
});

test("writes are structurally absent from a program", async () => {
  const error = await fails("return await sdk.notes.send({})", "unknown_symbol");
  assert.equal(error.symbol, "sdk.notes.send");
  assert.deepEqual(error.valid_options, ["sdk.notes.search"]);
  assert.deepEqual((await fails("return sdk.note.search({})", "unknown_symbol")).valid_options, [
    "sdk.notes",
    "sdk.stats",
  ]);
  // Computed names evade the static check; the binding still does not exist.
  const computed = await fails('return await sdk["notes"]["send"]({})', "unknown_symbol");
  assert.equal(computed.symbol, "sdk.notes.send");
  assert.deepEqual(
    await ok(`
      const names = Object.keys(sdk).map((key) => [key, Object.keys(sdk[key])]);
      let frozen = false;
      try { sdk["notes"]["send"] = () => 1; } catch { frozen = true; }
      return { names, frozen, send: typeof sdk["notes"]["send"] };`),
    {
      names: [
        ["notes", ["search"]],
        ["stats", ["count"]],
      ],
      frozen: true,
      send: "undefined",
    },
  );
  // Even a runner that forges a request reaches only registered reads.
  const forging = {
    run: async ({ invoke }) => ({ reason: "sdk_error", ...(await invoke("sdk.notes.send", {})) }),
  };
  await fails("return 1", "unknown_symbol", {}, make({ runner: forging }));
});

/** Bypass the static checks to exercise the process and realm directly. */
const direct = (source, runner = new SubprocessRunner(), extra = {}) =>
  runner.run({
    source,
    root: "sdk",
    bindings: registry.bindings,
    timeoutMs: 5000,
    maxCalls: 4,
    maxResultBytes: 4096,
    signal: AbortSignal.timeout(5000),
    invoke: (symbol, args) =>
      registry.invoke(symbol, args, { signal: AbortSignal.timeout(5000), context: undefined }),
    ...extra,
  });

test("default runner has no host globals, modules or code generation", async () => {
  const result = await direct(`
    const attempt = async (f) => { try { return String(await f()); } catch (e) { return "denied"; } };
    const names = ["process", "require", "module", "fetch", "WebSocket", "Buffer", "setTimeout",
      "console", "WebAssembly", "SharedArrayBuffer"];
    const imported = await import("node:fs").catch((e) => e);
    return {
      globals: names.filter((name) => name in globalThis),
      fs: typeof imported.readFileSync,
      eval: await attempt(() => eval("1")),
      fn: await attempt(() => Function("return 1")()),
      sdk: await attempt(() => sdk.notes.search.constructor("return process")()),
      hostError: await attempt(() => imported.constructor.constructor("return process")().pid),
    };`);
  assert.deepEqual(result, {
    ok: true,
    value: {
      globals: [],
      fs: "undefined",
      eval: "denied",
      fn: "denied",
      sdk: "denied",
      hostError: "denied",
    },
  });
});

const replaced = (script, inspect) =>
  new SubprocessRunner({
    wrap: (command) => {
      inspect?.(command);
      return { command: process.execPath, args: ["-e", script] };
    },
  });

test("default runner passes an empty environment and restricts the process", async () => {
  process.env.BLITZ_SYNTHETIC_MARKER = "synthetic";
  let command;
  const result = await direct(
    "",
    replaced(
      'console.log(JSON.stringify({ type: "done", value: Object.keys(process.env) }))',
      (value) => (command = value),
    ),
  );
  delete process.env.BLITZ_SYNTHETIC_MARKER;
  assert.deepEqual(result, { ok: true, value: [] });
  assert.equal(command.args.includes("--permission"), true);
  assert.deepEqual(
    command.args.filter((arg) => arg.startsWith("--allow")),
    [`--allow-fs-read=${command.codeDirectory}`],
  );
});

test("runner treats child output as untrusted and bounds it", async () => {
  for (const script of [
    'console.log("not json")',
    'console.log(JSON.stringify({ type: "unknown" }))',
    "process.exit(3)",
  ])
    assert.deepEqual(await direct("", replaced(script)), { ok: false, reason: "crashed" });
  assert.deepEqual(
    await direct("", replaced('process.stdout.write("x".repeat(1e6)); setInterval(() => {}, 1e3)')),
    { ok: false, reason: "result_too_large" },
  );
  assert.deepEqual(await direct("", new SubprocessRunner({ nodePath: "/nonexistent/node" })), {
    ok: false,
    reason: "crashed",
  });
});

test("aborting kills a busy child process", async () => {
  const controller = new AbortController();
  let pid;
  const script = `console.log(JSON.stringify({ type: "call", id: 1, symbol: String(process.pid) }));
    setTimeout(() => { while (true); }, 10)`;
  const result = await direct("", replaced(script), {
    signal: controller.signal,
    invoke: async (symbol) => {
      pid = Number(symbol);
      setTimeout(() => controller.abort(), 50);
      return { ok: true, value: null };
    },
  });
  assert.equal(result.ok, false);
  const deadline = Date.now() + 5000;
  const alive = () => {
    try {
      return process.kill(pid, 0);
    } catch {
      return false;
    }
  };
  while (alive() && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(alive(), false);
});

test("timeouts cover busy loops, stalled handlers and uncooperative runners", async () => {
  const started = Date.now();
  for (const code of ["while (true) {}", "await new Promise(() => {})", "for (;;) await null"])
    await fails(code, "timeout", { timeout_ms: 300 });
  let aborted = false;
  const stalled = make({
    registry: registryOf({
      search: search((_input, { signal }) => {
        signal.addEventListener("abort", () => (aborted = true));
        return new Promise(() => {});
      }),
    }),
  });
  await fails(
    'return await sdk.notes.search({ query: "x" })',
    "timeout",
    { timeout_ms: 500 },
    stalled,
  );
  assert.equal(aborted, true);
  const ignoring = make({ runner: { run: () => new Promise(() => {}) } });
  await fails("return 1", "timeout", { timeout_ms: 20 }, ignoring);
  assert.ok(Date.now() - started < 5000);
});

test("request limits are checked before running", async () => {
  const unused = make({
    runner: { run: () => assert.fail("must not run") },
    limits: { maxCodeBytes: 20 },
  });
  for (const timeout_ms of [0, -1, 1.5, 60_001, Number.NaN]) {
    const error = await fails("return 1", "invalid_request", { timeout_ms }, unused);
    assert.equal(error.invalid_field, "timeout_ms");
  }
  await fails("  ", "invalid_request", {}, unused);
  await fails("return 1".padEnd(21), "invalid_request", {}, unused);
  for (const limits of [{ maxCalls: 0 }, { defaultTimeoutMs: 70_000 }, { maxResultBytes: 1.5 }])
    assert.throws(() => make({ limits }), RangeError);
});

test("call budget ends the program even if it catches errors", async () => {
  let calls = 0;
  const service = make({
    registry: registryOf({ search: search(() => ({ items: [String(++calls)] })) }),
    limits: { maxCalls: 3 },
  });
  const error = await fails(
    'for (;;) { try { await sdk.notes.search({ query: "x" }); } catch {} }',
    "call_limit",
    {},
    service,
  );
  assert.equal(error.symbol, "sdk.notes.search");
  assert.equal(calls, 3);
});

test("cancellation aborts a program", async () => {
  const signal = AbortSignal.timeout(50);
  const outcome = await codeact.run({ code: "while (true) {}" }, { ...call, signal });
  assert.equal(outcome.error.code, "aborted");
  const early = await codeact.run({ code: "return 1" }, { ...call, signal });
  assert.equal(early.error.code, "aborted");
});

test("argument errors explain the correction", async () => {
  const typo = await fails('return await sdk.notes.search({ qurey: "x" })', "invalid_argument");
  assert.deepEqual(typo, {
    code: "invalid_argument",
    symbol: "sdk.notes.search",
    invalid_field: "qurey",
    message: "Unrecognized input field",
    valid_options: ["limit", "order", "query"],
    expected_signature: registry.signature("sdk.notes.search"),
    hint: "Did you mean `query`?",
  });
  const option = await fails(
    'return await sdk.notes.search({ query: "x", order: "new" })',
    "invalid_argument",
  );
  assert.equal(option.invalid_field, "order");
  assert.deepEqual(option.valid_options, ["newest", "oldest"]);
  const range = await fails(
    'return await sdk.notes.search({ query: "x", limit: 0 })',
    "invalid_argument",
  );
  assert.equal(range.invalid_field, "limit");
  assert.match(range.hint, /^Example: return await/u);
  assert.equal(
    (await fails('return await sdk.notes.search("x")', "invalid_argument")).invalid_field,
    null,
  );
  // A program may inspect and recover from the same envelope.
  assert.deepEqual(
    await ok(`try { await sdk.notes.search({ query: "x", order: "new" }); }
      catch (error) { return [error.code, error.valid_options]; }`),
    ["invalid_argument", ["newest", "oldest"]],
  );
});

test("handler failures do not leak internals", async () => {
  const service = (handler) => make({ registry: registryOf({ search: search(handler) }) });
  const code = 'return await sdk.notes.search({ query: "x" })';
  const hidden = await fails(
    code,
    "handler_error",
    {},
    service(() => {
      throw new Error("synthetic-internal-detail");
    }),
  );
  assert.doesNotMatch(JSON.stringify(hidden), /synthetic-internal-detail/u);
  const declared = await fails(
    code,
    "note_not_found",
    {},
    service(() => {
      throw new CodeActError("note_not_found", "No such note", { hint: "Search first." });
    }),
  );
  assert.equal(declared.hint, "Search first.");
  await fails(
    code,
    "invalid_output",
    {},
    service(() => ({ items: [1] })),
  );
  const thrown = await fails("\nreturn null.x", "runtime_error");
  assert.match(thrown.message, /^TypeError: .*\(line 2\)$/u);
  await fails("return 1n", "runtime_error");
  await fails('throw "x"', "runtime_error");
  await fails(
    "return 1",
    "runner_error",
    {},
    make({ runner: { run: () => Promise.reject(new Error("x")) } }),
  );
});

test("inline_bounded returns complete JSON up to the hard limit", async () => {
  const service = make({ limits: { maxResultBytes: 1002 } });
  const result = await service.handle({ code: 'return "x".repeat(1000)' }, call);
  const structuredContent = { result: "x".repeat(1000) };
  const text = JSON.stringify(structuredContent);
  assert.deepEqual(result, { content: [{ type: "text", text }], structuredContent });
  const single = make({ textContent: false });
  assert.deepEqual(await single.handle({ code: "return 1" }, call), {
    content: [],
    structuredContent: { result: 1 },
  });
  const over = await service.handle({ code: 'return "x".repeat(1001)' }, call);
  assert.equal(over.isError, true);
  assert.equal(over.structuredContent.error.code, "result_too_large");
  const flood = await service.handle({ code: 'return "x".repeat(5e6)' }, call);
  assert.equal(flood.structuredContent.error.code, "result_too_large");
});

test("resource_link spills privately with a lifetime", async () => {
  let now = 1000;
  const store = new MemoryOverflowStore({ now: () => now });
  const overflow = { mode: "resource_link", store, inlineBytes: 200, ttlMs: 60 };
  const service = make({ overflow });
  const small = await service.handle({ code: "return 1" }, call);
  assert.deepEqual(small.structuredContent, { result: 1 });
  assert.deepEqual(small.content, [{ type: "text", text: '{"result":1}' }]);
  // The text copy does not count towards the threshold.
  const near = await service.handle({ code: 'return "x".repeat(120)' }, call);
  assert.equal(near.content[0].type, "text");
  const large = await service.handle({ code: 'return "x".repeat(1000)' }, call);
  assert.deepEqual(large.structuredContent.overflow, true);
  const [link] = large.content;
  assert.equal(link.type, "resource_link");
  const stored = store.read(link.uri, "synthetic-user");
  assert.equal(stored.cacheScope, "private");
  assert.equal(stored.ttlMs, 60);
  assert.deepEqual(JSON.parse(stored.contents[0].text).structuredContent, {
    result: "x".repeat(1000),
  });
  assert.equal(store.read(link.uri, "another-user"), undefined);
  now += 60;
  assert.equal(store.read(link.uri, "synthetic-user"), undefined);
  const full = make({
    overflow: { ...overflow, store: new MemoryOverflowStore({ maxBytes: 10 }) },
  });
  const failed = await full.handle({ code: 'return "x".repeat(1000)' }, call);
  assert.equal(failed.structuredContent.error.code, "overflow_unavailable");
  const anonymous = await service.handle(
    { code: 'return "x".repeat(1000)' },
    { ...call, principal: "" },
  );
  assert.equal(anonymous.structuredContent.error.code, "overflow_unavailable");
  assert.throws(() => make({ overflow: { ...overflow, ttlMs: 0 } }), RangeError);
});

test("registered tool serves help, programs and spilled results over MCP", async () => {
  const store = new MemoryOverflowStore();
  const service = make({
    overflow: { mode: "resource_link", store, inlineBytes: 500, ttlMs: 5000 },
  });
  const handler = core.createHttpHandler(() => {
    const server = core.createServer({ name: "example.test/notes", version: "2.0.0" });
    registerCodeActTool(server, "notes_read", service, {
      description: 'Read notes with a program. Start with {"help":"index"}.',
      resolve: () => ({ context: undefined, principal: "synthetic-user" }),
    });
    attachOverflowStore(server, store, store.root, () => "synthetic-user");
    return server;
  });
  const client = await connectHttp(
    new URL("https://example.test/mcp"),
    { name: "example.test/client", version: "2.0.0" },
    {},
    { fetch: (url, init) => handler.fetch(new Request(url, init)) },
  );
  try {
    const { tools } = await client.listTools();
    assert.equal(tools.length, 1);
    assert.equal(tools[0].annotations.readOnlyHint, true);
    assert.ok(JSON.stringify(tools).length < 1024);
    const tool = (args) => client.callTool({ name: "notes_read", arguments: args });
    const index = await tool({ help: "index" });
    assert.equal(index.structuredContent.catalog_digest, registry.catalogDigest);
    assert.deepEqual(JSON.parse(index.content[0].text), index.structuredContent);
    const value = await tool({ code: "return (await sdk.stats.count()).total" });
    assert.deepEqual(value.structuredContent, { result: 3 });
    const spilled = await tool({ code: 'return "x".repeat(1000)' });
    const read = await client.readResource({ uri: spilled.content[0].uri });
    assert.equal(JSON.parse(read.contents[0].text).structuredContent.result.length, 1000);
    for (const args of [{}, { help: "index", code: "return 1" }]) {
      const invalid = await tool(args);
      assert.equal(invalid.isError, true);
      assert.equal(invalid.structuredContent.error.code, "invalid_request");
    }
  } finally {
    await client.close();
    await handler.close();
  }
});

test("concurrent programs are bounded and queued in order", async () => {
  const started = [];
  const finish = [];
  const runner = {
    run: ({ source }) => {
      started.push(source.trim());
      return new Promise((resolve) => finish.push(() => resolve({ ok: true, value: null })));
    },
  };
  const service = make({ runner, limits: { maxConcurrent: 1, maxQueued: 2 } });
  // The program check runs on another thread before the runner starts.
  const until = async (count) => {
    while (started.length < count) await new Promise((resolve) => setTimeout(resolve, 1));
  };
  const cancel = new AbortController();
  const first = run("return 1", {}, service);
  const cancelled = service.run({ code: "return 2" }, { ...call, signal: cancel.signal });
  const third = run("return 3", {}, service);
  await until(1);
  assert.deepEqual(started, ["return 1"]);
  assert.equal((await fails("return 4", "busy", {}, service)).hint, "Retry shortly.");
  cancel.abort();
  assert.equal((await cancelled).error.code, "aborted");
  // The cancelled request gave its place in the queue back, but not a slot.
  await fails("return 5", "busy", { timeout_ms: 20 }, service);
  finish.shift()();
  assert.equal((await first).ok, true);
  await until(2);
  assert.deepEqual(started, ["return 1", "return 3"]);
  finish.shift()();
  assert.equal((await third).ok, true);
  const last = run("return 6", {}, service);
  await until(3);
  finish.shift()();
  assert.equal((await last).ok, true);
  assert.throws(() => make({ limits: { maxConcurrent: 0 } }), RangeError);
  make({ limits: { maxQueued: 0 } });
});

test("a timed-out program holds its slot until the runner settles", async () => {
  let settle;
  const runner = { run: () => new Promise((resolve) => (settle = resolve)) };
  const service = make({ runner, limits: { maxConcurrent: 1, maxQueued: 0 } });
  await fails("return 1", "timeout", { timeout_ms: 10 }, service);
  await fails("return 1", "busy", {}, service);
  settle({ ok: false, reason: "crashed" });
  await new Promise((resolve) => setImmediate(resolve));
  await fails("return 1", "timeout", { timeout_ms: 10 }, service);
});

test("a program that defeats the parser harms neither the host nor later programs", async () => {
  const ticks = [];
  const timer = setInterval(() => ticks.push(performance.now()), 20);
  // Each level doubles the parse time.
  const slow = fails("return " + "<a>(".repeat(40), "syntax_error");
  const next = ok("const value: number = 1; return value;");
  assert.match((await slow).hint, /simpler statements/u);
  assert.equal(await next, 1);
  clearInterval(timer);
  assert.ok(ticks.length > 20, "the event loop kept running");
  // Without brackets, nesting exhausts the stack of the stripper or of V8 instead.
  for (const language of ["ts", "js"]) {
    const error = await fails("return " + "!".repeat(60_000) + "1", "syntax_error", { language });
    assert.match(error.hint, /simpler statements/u);
    assert.equal(await ok("const value: number = 2; return value;"), 2);
  }
});

test("core entrypoint needs a runner and does not load the MCP SDK", async () => {
  assert.equal(Object.hasOwn(engine, "SubprocessRunner"), false);
  const seen = new Set();
  const visit = (url) => {
    if (seen.has(url.href)) return;
    seen.add(url.href);
    for (const [, name] of readFileSync(url, "utf8").matchAll(/(?:from|import) "([^"]+)"/gu))
      if (name.startsWith(".")) visit(new URL(name, url));
      else assert.ok(name === "zod" || name.startsWith("node:"), name);
  };
  visit(new URL(import.meta.resolve("blitz-mcp/codeact/core")));
  const service = new engine.CodeActEngine({ registry, runner: new SubprocessRunner() });
  assert.equal(await ok("return (await sdk.stats.count()).total", {}, service), 3);
});

const bwrapPath = process.env.PATH.split(":")
  .map((directory) => directory + "/bwrap")
  .find((path) => existsSync(path));
const wrap = bwrapPath && bwrapSandbox({ bwrapPath });
// Run a script with full Node privileges, so that only bwrap can stop it.
const contained = (script) =>
  direct(
    "",
    new SubprocessRunner({
      wrap: ({ command, codeDirectory }) => wrap({ command, args: ["-e", script], codeDirectory }),
    }),
  );
const report = "console.log(JSON.stringify({ type: 'done', value }))";
const bwrapAvailable = wrap && (await contained(`const value = 1; ${report}`)).ok;
if (process.env.BLITZ_REQUIRE_BWRAP === "1") assert.ok(bwrapAvailable, "bwrap must be usable");

test("bwrap sandbox runs programs and stops them", { skip: !bwrapAvailable }, async () => {
  const service = make({ runner: new SubprocessRunner({ wrap }) });
  assert.equal(await ok("return (await sdk.stats.count()).total", {}, service), 3);
  await fails("while (true) {}", "timeout", { timeout_ms: 500 }, service);
});

test(
  "bwrap sandbox contains a process that escaped the realm",
  { skip: !bwrapAvailable },
  async () => {
    const listener = createServer((socket) => socket.destroy());
    await new Promise((resolve) => listener.listen(0, "127.0.0.1", resolve));
    try {
      const result = await contained(`
      const fs = require("node:fs");
      const net = require("node:net");
      const denied = (f) => { try { f(); return false; } catch { return true; } };
      const connect = () => new Promise((resolve) => {
        const socket = net.connect(${listener.address().port}, "127.0.0.1");
        socket.on("connect", () => resolve("connected")).on("error", (error) => resolve(error.code));
      });
      connect().then((network) => {
        const value = {
          network,
          environment: Object.keys(process.env).filter((name) => name !== "PWD"),
          interfaces: denied(() => require("node:os").networkInterfaces()),
          passwd: denied(() => fs.readFileSync("/etc/passwd")),
          sources: denied(() => fs.readFileSync(${JSON.stringify(import.meta.filename)})),
          write: ["/x", "/tmp/x", "/usr/x"].every((path) => denied(() => fs.writeFileSync(path, ""))),
          hostProcess: fs.existsSync("/proc/${process.pid}/environ") && ${process.pid} > 100,
        };
        ${report};
      });`);
      assert.deepEqual(result, {
        ok: true,
        value: {
          network: "EPERM",
          environment: [],
          interfaces: true,
          passwd: true,
          sources: true,
          write: true,
          hostProcess: false,
        },
      });
    } finally {
      listener.close();
    }
  },
);

const pythonPath = process.env.PATH.split(":")
  .map((directory) => directory + "/python3")
  .filter((path) => existsSync(path))
  .map((path) => realpathSync(path))[0];

test("bwrap sandbox filters system calls", { skip: !bwrapAvailable || !pythonPath }, async () => {
  const x64 = process.arch === "x64";
  // Each succeeds, or fails differently, in the same sandbox without the filter.
  const calls = {
    socket: [x64 ? 41 : 198, 1, 1, 0],
    clone: [x64 ? 56 : 220, 0x10000000, 0, 0, 0, 0],
    unshare: [x64 ? 272 : 97, 0x1000_0000],
    ptrace: [x64 ? 101 : 117, 0, 0, 0, 0],
    keyctl: [x64 ? 250 : 219, 0, -3, 0],
    userfaultfd: [x64 ? 323 : 282, 1],
    io_uring_setup: [425, 0, 0],
    clone3: [435, 0, 0],
  };
  const script = `
import ctypes, json, os
libc = ctypes.CDLL(None, use_errno=True)
value = {}
for name, call in json.loads('${JSON.stringify(calls)}').items():
    ctypes.set_errno(0)
    result = libc.syscall(*map(ctypes.c_long, call))
    if name == "clone" and result == 0:
        os._exit(0)
    value[name] = ctypes.get_errno()
value["mode"] = [l.split()[1] for l in open("/proc/self/status") if l.startswith("Seccomp:")][0]
print(json.dumps({"type": "done", "value": value}), flush=True)`;
  const probe = (filtered) =>
    direct(
      "",
      new SubprocessRunner({
        wrap: ({ codeDirectory }) => {
          const wrapped = wrap({ command: pythonPath, args: ["-c", script], codeDirectory });
          if (filtered) return wrapped;
          const at = wrapped.args.indexOf("--seccomp");
          return { command: wrapped.command, args: wrapped.args.toSpliced(at, 2) };
        },
      }),
    );
  const EPERM = 1;
  const ENOSYS = 38;
  const refused = {
    socket: EPERM,
    unshare: EPERM,
    clone: EPERM,
    ptrace: EPERM,
    keyctl: EPERM,
    userfaultfd: EPERM,
    io_uring_setup: ENOSYS,
    clone3: ENOSYS,
  };
  assert.deepEqual(await probe(true), { ok: true, value: { ...refused, mode: "2" } });
  const control = await probe(false);
  assert.equal(control.ok, true);
  assert.equal(control.value.mode, "0");
  for (const name of ["socket", "unshare", "clone", "ptrace", "clone3"])
    assert.notEqual(control.value[name], refused[name], name);
});

test("seccomp filter decides by architecture, number and clone flags", async () => {
  const { seccompFilter } = await import(new URL("../dist/codeact/seccomp.js", import.meta.url));
  const run = (arch, audit, number, argument = 0) => {
    const filter = seccompFilter(arch);
    const code = new DataView(filter.buffer);
    const data = { 0: number, 4: audit, 16: argument };
    let accumulator = 0;
    for (let at = 0; ; at++) {
      const value = code.getUint32(at * 8 + 4, true);
      const branch = (taken) => (at += code.getUint8(at * 8 + (taken ? 2 : 3)));
      switch (code.getUint16(at * 8, true)) {
        case 0x20:
          accumulator = data[value];
          break;
        case 0x15:
          branch(accumulator === value);
          break;
        case 0x35:
          branch(accumulator >= value);
          break;
        case 0x45:
          branch((accumulator & value) !== 0);
          break;
        case 0x06:
          return value;
        default:
          assert.fail("unknown instruction");
      }
    }
  };
  const [ALLOW, KILL, EPERM, ENOSYS] = [0x7fff_0000, 0x8000_0000, 0x5_0001, 0x5_0026];
  const machines = [
    { arch: "x64", audit: 0xc000_003e, read: 0, socket: 41, clone: 56 },
    { arch: "arm64", audit: 0xc000_00b7, read: 63, socket: 198, clone: 220 },
  ];
  for (const { arch, audit, read, socket, clone } of machines) {
    assert.equal(run(arch, audit, read), ALLOW);
    assert.equal(run(arch, audit, socket), EPERM);
    assert.equal(run(arch, audit, 435), ENOSYS);
    assert.equal(run(arch, audit, clone, 0x3d_0f00), ALLOW, "a thread");
    assert.equal(run(arch, audit, clone, 0x1000_0011), EPERM, "a user namespace");
    assert.equal(run(arch, 0x4000_0003, read), KILL, "a 32-bit call");
  }
  assert.equal(run("x64", 0xc000_003e, 0x4000_0029), ENOSYS, "an x32 call");
  assert.throws(() => seccompFilter("riscv64"), TypeError);
});

// Run the tests in a delegated systemd unit and name its cgroup here.
const parent = process.env.BLITZ_TEST_CGROUP;
const limits = { parent, memoryBytes: 192 * 1024 * 1024, maxProcesses: 32 };
const limited = parent && bwrapPath && bwrapSandbox({ bwrapPath, limits });

test("bwrap sandbox limits memory and processes", { skip: !limited }, async () => {
  const groups = () => readdirSync(parent).filter((name) => name.startsWith("blitz-"));
  const service = make({ runner: new SubprocessRunner({ wrap: limited }) });
  assert.equal(await ok("return (await sdk.stats.count()).total", {}, service), 3);
  // Buffers are outside the V8 heap, so the heap limit does not stop this.
  await fails(
    "const kept = []; while (true) kept.push(new Uint8Array(1 << 24).fill(1))",
    "runner_error",
    { timeout_ms: 20_000 },
    service,
  );
  await fails("while (true) {}", "timeout", { timeout_ms: 500 }, service);
  const inside = (script) =>
    direct(
      "",
      new SubprocessRunner({
        wrap: ({ command, codeDirectory }) =>
          limited({ command, args: ["-e", script], codeDirectory }),
      }),
    );
  const forked = await inside(`
    const { spawn } = require("node:child_process");
    const children = Array.from({ length: 40 }, () =>
      spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" }));
    let value = 0;
    for (const child of children) child.on("error", () => value++);
    setTimeout(() => ${report}, 500);`);
  assert.ok(!forked.ok || forked.value > 0, "the process limit must refuse some children");
  assert.deepEqual(groups(), [], "every group is removed");
});

test("bwrap sandbox refuses limits it cannot enforce", { skip: !bwrapPath }, () => {
  const sandbox = (value) => () =>
    bwrapSandbox({ bwrapPath, limits: { ...limits, parent: "/nonexistent", ...value } });
  assert.throws(sandbox({ memoryBytes: 1 }), RangeError);
  assert.throws(sandbox({ maxProcesses: 1 }), RangeError);
  assert.throws(sandbox({ parent: "relative" }), TypeError);
  assert.throws(sandbox({}), /delegated cgroup/u);
});

test("bwrap sandbox requires absolute paths", () => {
  assert.throws(() => bwrapSandbox({ bwrapPath: "bwrap" }), TypeError);
  const relative = bwrapSandbox({ bwrapPath: "/usr/bin/bwrap", readOnlyPaths: [] });
  assert.throws(() => relative({ command: "node", args: [], codeDirectory: "/x" }), TypeError);
});

test("stdio entry serves only the released protocol", async () => {
  const interop = new URL("../bin/interop.mjs", import.meta.url).pathname;
  const client = await connectStdio(
    { command: process.execPath, args: [interop, "server", "--stdio"] },
    { name: "example.test/client", version: "2.0.0" },
  );
  try {
    assert.equal(client.getNegotiatedProtocolVersion(), "2026-07-28");
    const result = await client.callTool({ name: "echo", arguments: { text: "x" } });
    assert.deepEqual(result.structuredContent, { text: "x" });
  } finally {
    await client.close();
  }
});
