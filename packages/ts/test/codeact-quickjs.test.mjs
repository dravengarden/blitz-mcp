import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { mock, test } from "node:test";
import { z } from "zod";
import { CodeActEngine, NamespaceRegistry, readMethod } from "blitz-mcp/codeact/portable";
import { QuickJsRunner } from "blitz-mcp/codeact/quickjs";

const wasm = await WebAssembly.compile(
  readFileSync(new URL(import.meta.resolve("quickjs-wasi/quickjs.wasm"))),
);
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let calls = 0;
const registry = new NamespaceRegistry({
  root: "sdk",
  namespaces: {
    notes: {
      description: "Sample notes",
      methods: {
        get: readMethod({
          effect: "read",
          summary: "Read a sample note",
          example: 'return await sdk.notes.get({ id: "a" })',
          input: z.object({ id: z.string(), delay: z.number().default(0) }),
          output: z.string(),
          handler: async ({ id, delay }) => {
            calls++;
            await wait(delay);
            return id;
          },
        }),
      },
    },
  },
});
const engineWith = (options = {}, limits = {}) =>
  new CodeActEngine({ registry, limits, runner: new QuickJsRunner({ wasm, ...options }) });
const engine = engineWith();
const run = (code, timeout_ms = 2_000, service = engine, signal = undefined) =>
  service.run({ code, timeout_ms }, { context: undefined, signal });
const code = (outcome) => (outcome.ok ? outcome.value : outcome.error.code);

/** Every module that an entry of the package loads, except its npm dependencies. */
function reachable(entry) {
  const seen = new Set();
  const external = new Set();
  const visit = (url) => {
    if (seen.has(url.href)) return;
    seen.add(url.href);
    const text = readFileSync(url, "utf8");
    for (const [, name] of text.matchAll(/(?:from|import)\s*\(?\s*"([^"]+)"/gu))
      if (name.startsWith(".")) visit(new URL(name, url));
      else external.add(name);
  };
  visit(new URL(import.meta.resolve(entry)));
  return [...external].sort();
}

test("portable entries need no Node module except crypto", () => {
  assert.deepEqual(reachable("blitz-mcp/codeact/portable"), ["node:crypto", "zod"]);
  assert.deepEqual(reachable("blitz-mcp/codeact/quickjs"), ["node:crypto", "quickjs-wasi", "zod"]);
});

test("only the QuickJS entry needs the optional peer", () => {
  for (const name of ["", "/codeact", "/codeact/core", "/codeact/portable"])
    assert.equal(reachable("blitz-mcp" + name).includes("quickjs-wasi"), false);
});

test("a computing program stops close to its deadline", async () => {
  for (const program of [
    "for (;;) {}",
    "for (;;) { try { for (;;) {} } catch {} }",
    "const g = async () => { for (;;) {} };\nconst f = () => g().catch(f);\nreturn await f();",
    "return /^(a+)+$/.test('a'.repeat(40) + 'b');",
  ]) {
    const start = performance.now();
    assert.equal(code(await run(program, 300)), "timeout");
    assert.ok(performance.now() - start < 400, program);
  }
});

test("the step limit works while the clock stands still", async () => {
  const service = engineWith({ maxInterrupts: 20 });
  mock.timers.enable({ apis: ["Date"] });
  try {
    for (const program of ["for (;;) {}", "for (;;) await 0;"]) {
      const outcome = await run(program, 60_000, service);
      assert.equal(code(outcome), "timeout");
      assert.match(outcome.error.message, /computed for too long/u);
    }
  } finally {
    mock.timers.reset();
  }
});

test("a program that nothing can continue fails at once", async () => {
  const start = performance.now();
  const outcome = await run("await new Promise(() => {});", 5_000);
  assert.equal(code(outcome), "runtime_error");
  assert.match(outcome.error.message, /never settles/u);
  assert.ok(performance.now() - start < 1_000);
});

test("waiting programs end at their deadline and when cancelled", async () => {
  const slow = "return await sdk.notes.get({ id: 'a', delay: 400 });";
  assert.equal(code(await run(slow, 50)), "timeout");
  const controller = new AbortController();
  setTimeout(() => controller.abort(), 20);
  assert.equal(code(await run(slow, 2_000, engine, controller.signal)), "aborted");
  // The late answers arrive after both machines are gone.
  await wait(450);
  assert.equal(code(await run("return 1;")), 1);
});

test("a program may return before its calls are answered", async () => {
  assert.equal(code(await run("sdk.notes.get({ id: 'a', delay: 50 });\nreturn 1;")), 1);
  await wait(80);
});

test("heap, arguments and results are bounded", async () => {
  assert.equal(
    code(await run("const a = [];\nfor (;;) a.push('x'.repeat(1e5) + a.length);")),
    "runner_error",
  );
  assert.equal(
    code(await run("const a = 'x'.repeat(1 << 20);\nreturn Array(40).fill(a);")),
    "runner_error",
  );
  assert.equal(code(await run("return 'x'.repeat(2 << 20);")), "result_too_large");
  const before = calls;
  const outcome = await run(
    "try { await sdk.notes.get({ id: 'x'.repeat(1e5) }); } catch {}\nreturn 1;",
  );
  assert.equal(code(outcome), "runtime_error");
  assert.match(outcome.error.message, /exceed 65536 bytes/u);
  assert.equal(calls, before);
  // Deep data exhausts the stack below the machine.
  const deep = await run("let a = [];\nfor (let i = 0; i < 1e5; i++) a = [a];\nreturn a;");
  assert.equal(code(deep), "runtime_error");
  assert.equal(code(await run("return 1;")), 1);
});

test("programs share nothing", async () => {
  await run("Object.prototype.leak = 1;\nArray.prototype.map = null;\nreturn 1;");
  assert.equal(
    code(await run("return [typeof {}.leak, typeof [].map];")).join(),
    "undefined,function",
  );
});

test("only ECMAScript names and the SDK exist", async () => {
  const names = await run(
    "return Reflect.ownKeys((0, Reflect.getPrototypeOf)(async () => {})).map(String);",
  );
  assert.equal(code(names).includes("constructor"), false);
  const typeofs = [
    "atob",
    "performance",
    "queueMicrotask",
    "DOMException",
    "std",
    "os",
    "send",
    "SharedArrayBuffer",
    "Atomics",
  ].map((name) => `typeof ${name}`);
  assert.deepEqual([...new Set(code(await run(`return [${typeofs.join(",")}];`)))], ["undefined"]);
});

test("TypeScript gets a clear answer", async () => {
  const outcome = await engine.run(
    { code: "const a: string = '';\nreturn a;", language: "ts" },
    { context: undefined },
  );
  assert.equal(code(outcome), "unsupported_syntax");
  const plain = await run("const a: string = '';\nreturn a;");
  assert.equal(code(plain), "syntax_error");
  assert.match(plain.error.hint, /without type annotations/u);
});

test("limits are validated", () => {
  for (const options of [
    { maxHeapMiB: 0 },
    { maxHeapMiB: 4096 },
    { maxInterrupts: -1 },
    { maxArgumentBytes: 1.5 },
  ])
    assert.throws(() => new QuickJsRunner({ wasm, ...options }), RangeError);
});

test("machines are released", () => {
  const script = `
    import { readFileSync } from "node:fs";
    import { QuickJsRunner } from "blitz-mcp/codeact/quickjs";
    const wasm = await WebAssembly.compile(readFileSync(new URL(import.meta.resolve("quickjs-wasi/quickjs.wasm"))));
    const runner = new QuickJsRunner({ wasm });
    const run = (source, timeoutMs) => runner.run({ source, root: "sdk", bindings: {}, timeoutMs,
      maxCalls: 1, maxResultBytes: 1000, signal: new AbortController().signal, invoke: async () => ({ ok: true, value: 1 }) });
    const used = () => { gc(); return process.memoryUsage().rss / 2 ** 20; };
    let start;
    for (let i = 0; i < 1000; i++) {
      await run(i % 2 ? "return 1" : "for (;;) {}", i % 2 ? 1000 : 1);
      if (i === 300) start = used();
    }
    process.stdout.write(String(used() - start));`;
  const child = spawnSync(process.execPath, ["--expose-gc", "--input-type=module", "-e", script], {
    cwd: new URL(".", import.meta.url),
    encoding: "utf8",
  });
  assert.equal(child.status, 0, child.stderr);
  assert.ok(Number(child.stdout) < 64, `${child.stdout} MiB`);
});
