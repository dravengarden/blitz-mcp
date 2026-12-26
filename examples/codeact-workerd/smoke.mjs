// Bundles the Worker, runs it in the real workerd on loopback, and checks its answers.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { copyFile, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { build } from "esbuild";
import workerd from "workerd";

const directory = await mkdtemp(join(import.meta.dirname, "dist-"));
let server;
try {
  await build({
    entryPoints: [join(import.meta.dirname, "worker.mjs")],
    outfile: join(directory, "worker.js"),
    bundle: true,
    format: "esm",
    minify: true,
    external: ["node:*"],
    plugins: [
      {
        // workerd compiles WebAssembly modules itself and refuses to do so at run time.
        name: "wasm",
        setup: ({ onResolve }) =>
          onResolve({ filter: /\.wasm$/ }, () => ({ path: "./quickjs.wasm", external: true })),
      },
    ],
  });
  await copyFile(
    new URL(import.meta.resolve("quickjs-wasi/quickjs.wasm")),
    join(directory, "quickjs.wasm"),
  );
  const config = join(directory, "config.capnp");
  await writeFile(
    config,
    `using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [(name = "main", worker = (
    modules = [
      (name = "worker.js", esModule = embed "worker.js"),
      (name = "./quickjs.wasm", wasm = embed "quickjs.wasm"),
    ],
    compatibilityDate = "2026-07-01",
    compatibilityFlags = ["nodejs_compat"],
  ))],
  sockets = [(name = "http", http = (), service = "main")],
);`,
  );
  server = spawn(
    workerd.default ?? workerd,
    ["serve", config, "--socket-addr=http=127.0.0.1:0", "--control-fd=3"],
    { stdio: ["ignore", "inherit", "inherit", "pipe"] },
  );
  const port = await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.once("exit", (code) => reject(new Error(`workerd ended with ${code}`)));
    server.stdio[3].on("data", (data) => {
      const event = JSON.parse(String(data).split("\n")[0]);
      if (event.event === "listen") resolve(event.port);
    });
  });
  const send = async (body) => {
    const response = await fetch(`http://127.0.0.1:${port}`, {
      method: "POST",
      body: JSON.stringify(body),
    });
    assert.equal(response.status, 200, await response.clone().text());
    return response.json();
  };
  const code = async (source) => {
    const outcome = await send({ code: source });
    return outcome.ok ? outcome.value : [outcome.error.code, outcome.error.message];
  };
  assert.equal((await send({ help: "index" })).ok, true);
  assert.equal(
    await code("return (await sdk.notes.list()).reduce((sum, { words }) => sum + words, 0);"),
    165,
  );
  assert.deepEqual(await code("return typeof fetch;"), [
    "forbidden_syntax",
    "fetch is not allowed (line 1)",
  ]);
  for (const loop of [
    "for (;;) {}",
    "for (;;) { try { for (;;) {} } catch {} }",
    "for (;;) await 0;",
  ])
    assert.deepEqual(await code(loop), ["timeout", "The program computed for too long"]);
  assert.equal((await code("return (1;"))[0], "syntax_error");
  assert.equal(
    (await code("const a = [];\nfor (;;) a.push('x'.repeat(1e5) + a.length);"))[0],
    "runner_error",
  );
  assert.equal((await code("return await sdk.notes.list({ a: 1 });"))[0], "invalid_argument");
  assert.equal(await code("return 1;"), 1);
  console.log("CodeAct runs in workerd.");
} finally {
  server?.kill();
  await rm(directory, { recursive: true, force: true });
}
