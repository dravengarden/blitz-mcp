/** Dependency-free: also loaded by the permission-restricted child process and the QuickJS runner. */
export const PROGRAM_FILENAME = "program.js";

/**
 * A script whose completion value is the zero-argument async program. Compile
 * with `lineOffset: -1` to keep the author's line numbers in messages.
 */
export function wrapProgram(source: string): string {
  return `(async () => {"use strict";\n${source}\n})`;
}

/**
 * Evaluated inside the new realm. Only strings cross from the host realm, and
 * `send` stays in this closure, so a program holds no host object.
 */
export const BOOTSTRAP: string = `(function (send, manifest) {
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
