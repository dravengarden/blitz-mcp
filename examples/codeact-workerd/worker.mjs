// CodeAct in a Worker. A computing program blocks this Worker until its step limit,
// so deploy it apart from the one that holds your state, and call it by a service binding.
import { CodeActEngine, NamespaceRegistry } from "blitz-mcp/codeact/portable";
import { QuickJsRunner } from "blitz-mcp/codeact/quickjs";
import wasm from "quickjs-wasi/quickjs.wasm";
import { methods } from "./methods.mjs";

const registry = new NamespaceRegistry({
  root: "sdk",
  namespaces: { notes: { description: "Sample notes", methods } },
});

export default {
  async fetch(request) {
    // Shared by the requests of one isolate, so that its concurrency limit applies.
    engine ??= new CodeActEngine({
      registry,
      // The clock stands still while a program computes, so its steps are counted.
      runner: new QuickJsRunner({ wasm, maxInterrupts: 2_000 }),
      limits: { maxConcurrent: 2, maxQueued: 0 },
    });
    const { help, code, timeout_ms } = await request.json();
    if (help !== undefined) return Response.json(engine.help(help));
    return Response.json(await engine.run({ code, timeout_ms }, { context: undefined }));
  },
};
let engine;
