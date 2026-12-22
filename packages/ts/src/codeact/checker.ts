import { once } from "node:events";
import { Worker } from "node:worker_threads";
import { failure } from "./errors.js";
import {
  tooComplex,
  type CheckedProgram,
  type ProgramSource,
  type ProgramSymbols,
} from "./program.js";

export interface CheckRequest extends ProgramSource, Pick<ProgramSymbols, "root" | "bindings"> {}

/** Ordinary programs take a few milliseconds; the first one also starts the thread. */
const CHECK_TIMEOUT_MS = 3_000;

/** What the thread replies; it cannot be used again when its parser broke. */
export interface Answer {
  readonly result: CheckedProgram;
  readonly broken: boolean;
}

function unavailable(): CheckedProgram {
  return { ok: false, error: failure("runner_error", "The program could not be checked") };
}

function start(stopped: () => void): Worker {
  const worker = new Worker(new URL("./check-worker.js", import.meta.url), {
    env: {},
    resourceLimits: { maxOldGenerationSizeMb: 128 },
  });
  // An error between two checks, or while the thread stops, must not end the host.
  worker.on("error", stopped);
  return worker;
}

/**
 * Checks programs on a thread that can be replaced. Parsing some short TypeScript
 * takes exponential time, and deep nesting permanently breaks Node's type stripper
 * in the thread that runs it. Neither may happen to the host.
 */
class ProgramChecker {
  #worker: Worker | undefined;
  #last: Promise<unknown> = Promise.resolve();

  /** One at a time, in order. Never rejects. */
  check(request: CheckRequest): Promise<CheckedProgram> {
    const result = this.#last.then(() => this.#run(request));
    this.#last = result;
    return result;
  }

  async #run(request: CheckRequest): Promise<CheckedProgram> {
    let worker: Worker;
    try {
      worker = this.#worker ??= start(() => {
        this.#worker = undefined;
      });
    } catch {
      // For example, Node's permission model without --allow-worker.
      return unavailable();
    }
    const done = new AbortController();
    const answer = await new Promise<Answer | CheckedProgram>((resolve) => {
      const listen = { signal: done.signal };
      const timer = setTimeout(() => resolve({ ok: false, error: tooComplex() }), CHECK_TIMEOUT_MS);
      done.signal.addEventListener("abort", () => clearTimeout(timer));
      once(worker, "message", listen).then(
        ([message]) => resolve(message as Answer),
        // Rejects when the thread fails, or once this check is done.
        () => resolve(unavailable()),
      );
      once(worker, "exit", listen).then(
        () => resolve(unavailable()),
        () => undefined,
      );
      worker.ref();
      worker.postMessage(request);
    });
    done.abort();
    if ("result" in answer && !answer.broken) {
      worker.unref();
      return answer.result;
    }
    this.#worker = undefined;
    void worker.terminate();
    return "result" in answer ? answer.result : answer;
  }
}

/** Shared by all engines, so that their number does not decide the number of threads. */
export const programChecker: ProgramChecker = new ProgramChecker();
