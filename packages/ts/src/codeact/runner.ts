import type { JsonValue } from "../types.js";
import type { CodeActFailure } from "./errors.js";
import type { InvokeResult } from "./registry.js";

export interface RunnerRequest {
  /** Validated JavaScript async function body. Wrap with `wrapProgram` to evaluate it. */
  readonly source: string;
  readonly root: string;
  /** Names of the only host functions that may be bound. All are read-only. */
  readonly bindings: Readonly<Record<string, readonly string[]>>;
  /** For engines that can also enforce limits themselves, e.g. workerd or a cgroup. */
  readonly timeoutMs: number;
  readonly maxCalls: number;
  readonly maxResultBytes: number;
  /** Stop and release everything when aborted. The executor aborts at its deadline. */
  readonly signal: AbortSignal;
  /** Dispatch one SDK call. Validated, counted and authorized on the host side. */
  readonly invoke: (symbol: string, args: unknown) => Promise<InvokeResult>;
}

export type RunnerResult =
  | { readonly ok: true; readonly value: JsonValue }
  /** An uncaught rejection returned by `invoke`. */
  | { readonly ok: false; readonly reason: "sdk_error"; readonly error: CodeActFailure }
  /** An exception in the program itself; only its message may be supplied. */
  | { readonly ok: false; readonly reason: "runtime_error"; readonly message: string }
  | { readonly ok: false; readonly reason: "result_too_large" | "crashed" };

/**
 * Execution boundary. Implementations must give a program no host environment
 * and no capability other than `invoke`. An external workerd/bwrap supervisor
 * implements this one method.
 */
export interface CodeActRunner {
  run(request: RunnerRequest): Promise<RunnerResult>;
}
