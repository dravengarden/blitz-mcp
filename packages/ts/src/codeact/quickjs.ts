/**
 * Runs CodeAct programs in QuickJS compiled to WebAssembly, in Node or workerd.
 * `quickjs-wasi` is an optional peer dependency; only this subpath imports it.
 */
import { EvalFlags, QuickJS, type JSValueHandle, type QuickJSOptions } from "quickjs-wasi";
import { utf8Length, type JsonValue } from "../types.js";
import type { CodeActFailure } from "./errors.js";
import type { CodeActRunner, RunnerRequest, RunnerResult } from "./runner.js";
import { BOOTSTRAP, PROGRAM_FILENAME } from "./wrap.js";

export interface QuickJsRunnerOptions {
  /** The compiled `quickjs-wasi/quickjs.wasm` of the installed version. */
  readonly wasm: QuickJSOptions["wasm"];
  /** Heap of one program. The WebAssembly instance needs a few MiB more. Default 32. */
  readonly maxHeapMiB?: number;
  /**
   * How often the engine may ask whether to go on, about once per 10,000 operations.
   * It is the only limit on computation where the clock stands still, as on
   * Cloudflare Workers. Default 100,000.
   */
  readonly maxInterrupts?: number;
  /** Largest JSON of the arguments of one SDK call. Default 64 KiB. */
  readonly maxArgumentBytes?: number;
}

type Message =
  | { readonly type: "call"; readonly id: number; readonly symbol: string; readonly args: unknown }
  | { readonly type: "done"; readonly value: JsonValue }
  | { readonly type: "failed_call"; readonly id: number }
  | { readonly type: "error"; readonly message: string };

/** About 500 nested calls, which fit into the stack of the host at every call depth. */
const MAX_STACK_BYTES = 128 * 1024;

/** Thrown through the WebAssembly frames, so that a program cannot catch it. */
class Stop extends Error {
  readonly result: RunnerResult;
  constructor(result: RunnerResult) {
    super("stopped");
    this.result = result;
  }
}
const crashed: RunnerResult = { ok: false, reason: "crashed" };

// Function constructors are reachable through any function; the global names are not enough.
const HARDEN = `for (const f of [function () {}, async () => {}, function* () {}, async function* () {}])
  delete Object.getPrototypeOf(f).constructor;
for (const name of ["eval", "Function", "performance", "queueMicrotask", "atob", "btoa", "DOMException"])
  delete globalThis[name];`;

/**
 * One fresh virtual machine per program, with ECMAScript built-ins and the SDK only.
 * A program cannot reach the host, but it computes on the thread of the caller and
 * blocks it until a limit stops it. Run it in a process or Worker of its own when
 * other work must go on. WebAssembly does not replace the sandbox of that process.
 */
export class QuickJsRunner implements CodeActRunner {
  readonly #wasm: QuickJSOptions["wasm"];
  readonly #memoryLimit: number;
  readonly #maxInterrupts: number;
  readonly #maxArgumentBytes: number;

  constructor(options: QuickJsRunnerOptions) {
    const { maxHeapMiB = 32, maxInterrupts = 100_000, maxArgumentBytes = 64 * 1024 } = options;
    if (![maxHeapMiB, maxInterrupts, maxArgumentBytes].every((n) => Number.isSafeInteger(n) && n))
      throw new RangeError("Invalid QuickJS limit");
    if (maxHeapMiB < 1 || maxHeapMiB > 1024 || maxInterrupts < 1 || maxArgumentBytes < 1)
      throw new RangeError("Invalid QuickJS limit");
    this.#wasm = options.wasm;
    this.#memoryLimit = maxHeapMiB * 1024 * 1024;
    this.#maxInterrupts = maxInterrupts;
    this.#maxArgumentBytes = maxArgumentBytes;
  }

  async run(request: RunnerRequest): Promise<RunnerResult> {
    const { signal } = request;
    if (signal.aborted) return crashed;
    const deadline = Date.now() + request.timeoutMs;
    let interrupts = 0;
    const vm = await QuickJS.create({
      wasm: this.#wasm,
      memoryLimit: this.#memoryLimit,
      maxStackSize: MAX_STACK_BYTES,
      timezoneOffset: 0,
      interruptHandler: () => {
        if (signal.aborted) throw new Stop(crashed);
        if (Date.now() >= deadline) throw new Stop({ ok: false, reason: "timeout" });
        if (++interrupts > this.#maxInterrupts) throw new Stop({ ok: false, reason: "step_limit" });
        return false;
      },
    });
    return new Promise((resolve) => {
      const failures = new Map<number, CodeActFailure>();
      let open = 0;
      let deliver: JSValueHandle | undefined;
      let settled = false;
      const finish = (result: RunnerResult, intact: boolean): void => {
        if (settled) return;
        settled = true;
        signal.removeEventListener("abort", abort);
        // After a stop, frames were skipped and the machine is only fit for collection.
        if (intact)
          try {
            deliver?.dispose();
            vm.dispose();
          } catch {
            // Freeing the instance is enough.
          }
        resolve(result);
      };
      const abort = (): void => finish(crashed, true);
      /** Run the machine until it waits. Every entry into it goes through here. */
      const enter = (step: () => void): void => {
        if (settled) return;
        let result: RunnerResult | undefined;
        try {
          step();
          vm.executePendingJobs();
          result = outcome;
          if (result === undefined && open === 0)
            result = {
              ok: false,
              reason: "runtime_error",
              message: "The program waits for a promise that never settles",
            };
        } catch (error) {
          if (error instanceof Stop) return finish(error.result, false);
          // V8 ran out of stack below the machine, for example in deeply nested JSON.
          const isDeep = error instanceof RangeError;
          return finish(
            isDeep ? { ok: false, reason: "runtime_error", message: error.message } : crashed,
            false,
          );
        }
        if (result !== undefined) finish(result, true);
      };
      let outcome: RunnerResult | undefined;
      const answer = async (id: number, symbol: string, args: unknown): Promise<void> => {
        const result = await request.invoke(symbol, args);
        if (settled) return;
        if (!result.ok) failures.set(id, result.error);
        const text = JSON.stringify({ id, ...result });
        open--;
        enter(() => {
          const value = vm.newString(text);
          vm.callFunction(deliver as JSValueHandle, vm.undefined, value).dispose();
          value.dispose();
        });
      };
      const receive = (text: string): void => {
        if (outcome !== undefined) return;
        const isCall = text.startsWith('{"type":"call"');
        const limit = isCall ? this.#maxArgumentBytes : request.maxResultBytes;
        // Room for the envelope of a message.
        if (text.length > limit + 1024 || utf8Length(text) > limit + 1024)
          // An error thrown here would become one of the program, which could catch it.
          return void (outcome = isCall
            ? {
                ok: false,
                reason: "runtime_error",
                message: `The arguments of an SDK call exceed ${limit} bytes`,
              }
            : { ok: false, reason: "result_too_large" });
        const message = JSON.parse(text) as Message;
        switch (message.type) {
          case "call":
            open++;
            answer(message.id, message.symbol, message.args).catch(() => finish(crashed, true));
            return;
          case "done":
            outcome = { ok: true, value: message.value };
            return;
          case "failed_call": {
            const error = failures.get(message.id);
            outcome = error === undefined ? crashed : { ok: false, reason: "sdk_error", error };
            return;
          }
          case "error":
            // The heap is full; the message of the engine for this case is more useful.
            outcome = message.message.startsWith("InternalError: out of memory")
              ? crashed
              : { ok: false, reason: "runtime_error", message: message.message };
        }
      };

      signal.addEventListener("abort", abort, { once: true });
      enter(() => {
        vm.evalCode(HARDEN).dispose();
        const bootstrap = vm.evalCode(BOOTSTRAP);
        const send = vm.newFunction("send", (text) => {
          receive((text as JSValueHandle).toString());
          return vm.undefined;
        });
        const manifest = vm.newString(
          JSON.stringify({ root: request.root, bindings: request.bindings }),
        );
        const realm = vm.callFunction(bootstrap, vm.undefined, send, manifest);
        deliver = realm.getProp("deliver");
        const run = realm.getProp("run");
        const program = this.#compile(vm, request.source);
        if (typeof program === "string") {
          outcome = { ok: false, reason: "syntax_error", message: program };
        } else {
          vm.callFunction(run, vm.undefined, program).dispose();
          program.dispose();
        }
        for (const handle of [run, realm, manifest, send, bootstrap]) handle.dispose();
      });
    });
  }

  /** The program as a function of the machine, or the message of its syntax error. */
  #compile(vm: QuickJS, source: string): JSValueHandle | string {
    try {
      // Both forms must parse, so a program cannot close the wrapper that holds it. The
      // source starts on the first line, which keeps the author's line numbers.
      vm.evalCode(
        `async function program() {${source}\n}`,
        PROGRAM_FILENAME,
        EvalFlags.COMPILE_ONLY | EvalFlags.STRICT,
      ).dispose();
      return vm.evalCode(`(async () => {"use strict";${source}\n})`, PROGRAM_FILENAME);
    } catch (error) {
      if (error instanceof Stop || !(error instanceof Error)) throw error;
      const line = /program\.js:(\d+)/u.exec(error.stack ?? "")?.[1];
      return error.message.replace(/^SyntaxError: /u, "") + (line ? ` (line ${line})` : "");
    }
  }
}
