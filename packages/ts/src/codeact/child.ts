/**
 * Entry of the default runner's child process; never import it. It receives one
 * start message and SDK replies on stdin, and writes one JSON message per line.
 * The parent treats everything written here as untrusted.
 */
import { createInterface } from "node:readline";
import { constants, createContext, Script } from "node:vm";
import { PROGRAM_FILENAME, wrapProgram } from "./wrap.js";

// Evaluated inside the new realm. Only strings cross from the host realm, and
// `send` stays in this closure, so a program holds no host object.
const BOOTSTRAP = `(function (send, manifest) {
  "use strict";
  const { parse, stringify } = JSON;
  const NativeError = Error;
  const { assign, create, defineProperty, freeze } = Object;
  const pending = new Map();
  const failedCalls = new WeakMap();
  const { root, bindings } = parse(manifest);
  let nextId = 0;
  for (const name of ["console", "WebAssembly", "SharedArrayBuffer", "Atomics"])
    delete globalThis[name];
  const call = (symbol, args) => new Promise((resolve, reject) => {
    const id = ++nextId;
    const text = stringify({ type: "call", id, symbol, args: args === undefined ? {} : args });
    pending.set(id, { resolve, reject });
    send(text);
  });
  const sdk = create(null);
  for (const namespace of Object.keys(bindings)) {
    const methods = create(null);
    for (const name of bindings[namespace])
      methods[name] = freeze((args) => call(root + "." + namespace + "." + name, args));
    sdk[namespace] = freeze(methods);
  }
  defineProperty(globalThis, root, { value: freeze(sdk) });
  return {
    deliver(text) {
      const message = parse(text);
      const waiter = pending.get(message.id);
      if (waiter === undefined) return;
      pending.delete(message.id);
      if (message.ok) return waiter.resolve(message.value);
      const error = assign(new NativeError(message.error.message), message.error);
      failedCalls.set(error, message.id);
      waiter.reject(error);
    },
    async run(program) {
      try {
        const json = stringify(await program());
        send('{"type":"done","value":' + (json === undefined ? "null" : json) + "}");
      } catch (error) {
        const object = typeof error === "object" && error !== null;
        const callId = object ? failedCalls.get(error) : undefined;
        if (callId !== undefined) return send(stringify({ type: "failed_call", id: callId }));
        let message = "The program threw a non-error value";
        try {
          if (object && typeof error.message === "string") {
            const line = /program\\.js:(\\d+)/.exec(String(error.stack));
            message = (error.name || "Error") + ": " + error.message +
              (line ? " (line " + line[1] + ")" : "");
          }
        } catch {}
        send(stringify({ type: "error", message: String(message) }));
      }
    },
  };
})`;

interface Realm {
  deliver(text: string): void;
  run(program: unknown): Promise<void>;
}
interface StartMessage {
  source: string;
  root: string;
  bindings: Record<string, string[]>;
}

const send = (text: string): void => {
  try {
    process.stdout.write(text + "\n");
  } catch {
    // A host-realm exception must not reach the program.
  }
};
// A rejected call that the program never awaited is not a result.
process.on("unhandledRejection", () => undefined);

const context = createContext(constants.DONT_CONTEXTIFY, {
  codeGeneration: { strings: false, wasm: false },
});
let realm: Realm | undefined;
createInterface({ input: process.stdin, crlfDelay: Infinity }).on("line", (line) => {
  if (realm !== undefined) {
    realm.deliver(line);
    return;
  }
  const { source, root, bindings } = JSON.parse(line) as StartMessage;
  const bootstrap = new Script(BOOTSTRAP).runInContext(context) as (
    send: (text: string) => void,
    manifest: string,
  ) => Realm;
  realm = bootstrap(send, JSON.stringify({ root, bindings }));
  let program: unknown;
  try {
    program = new Script(wrapProgram(source), {
      filename: PROGRAM_FILENAME,
      lineOffset: -1,
    }).runInContext(context);
  } catch (error) {
    // For a host whose own check does not use V8, which alone finds some errors.
    const { message, stack } = error as Error;
    const at = /^program\.js:(\d+)/u.exec(stack ?? "")?.[1];
    send(JSON.stringify({ type: "syntax_error", message: message + (at ? ` (line ${at})` : "") }));
    return;
  }
  void realm.run(program);
});
