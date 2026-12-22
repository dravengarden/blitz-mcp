/**
 * Transport-independent CodeAct: registry, help, validation and supervision.
 * It imports neither the MCP SDK nor a runner, so a host with its own transport,
 * storage and containment can depend on this subpath alone.
 */
import { canonicalJson, utf8Length, type JsonValue, type Sha256Digest } from "../types.js";
import { failure, type CodeActFailure } from "./errors.js";
import { help, type HelpResult } from "./help.js";
import { programChecker } from "./checker.js";
import type { InvokeResult, NamespaceRegistry } from "./registry.js";
import type { CodeActRunner, RunnerResult } from "./runner.js";
import { Slots } from "./slots.js";

export {
  CodeActError,
  codeActFailureSchema,
  failure,
  type CodeActErrorCode,
  type CodeActFailure,
} from "./errors.js";
export { help, type HelpDocument, type HelpResult } from "./help.js";
export { PROGRAM_FILENAME, wrapProgram } from "./wrap.js";
export {
  prepareProgram,
  type PreparedProgram,
  type ProgramLanguage,
  type ProgramSource,
  type ProgramSymbols,
} from "./program.js";
export {
  NamespaceRegistry,
  readMethod,
  type CallContext,
  type InvokeResult,
  type NamespaceDefinition,
  type ReadMethod,
  type ReadMethodDefinition,
  type RegistryOptions,
} from "./registry.js";
export type { CodeActRunner, RunnerRequest, RunnerResult } from "./runner.js";

export interface CodeActLimits {
  /** Used when a request omits `timeout_ms`. */
  readonly defaultTimeoutMs: number;
  readonly maxTimeoutMs: number;
  readonly maxCodeBytes: number;
  /** Maximum SDK calls per program; exceeding it ends the program. */
  readonly maxCalls: number;
  /** Hard limit on the returned JSON in either overflow mode. */
  readonly maxResultBytes: number;
  /** Programs whose runner may be live at once, counted until the runner settles. */
  readonly maxConcurrent: number;
  /** Requests that may wait for a slot; further ones fail at once with `busy`. */
  readonly maxQueued: number;
}
export const DEFAULT_CODEACT_LIMITS: CodeActLimits = Object.freeze({
  defaultTimeoutMs: 10_000,
  maxTimeoutMs: 60_000,
  maxCodeBytes: 64 * 1024,
  maxCalls: 16,
  maxResultBytes: 1024 * 1024,
  maxConcurrent: 8,
  maxQueued: 32,
});

export interface CodeActEngineOptions<C> {
  readonly registry: NamespaceRegistry<C>;
  /** Execution boundary. This entrypoint has no default on purpose. */
  readonly runner: CodeActRunner;
  readonly limits?: Partial<CodeActLimits>;
}
export interface CodeActRequest {
  readonly help?: string | undefined;
  readonly code?: string | undefined;
  readonly language?: "ts" | "js" | undefined;
  readonly timeout_ms?: number | undefined;
}
export interface CodeActCall<C> {
  readonly context: C;
  /** Authorization context that owns a spilled result. */
  readonly principal: string;
  readonly signal?: AbortSignal | undefined;
}
export type CodeActOutcome =
  | { readonly ok: true; readonly value: JsonValue }
  | { readonly ok: false; readonly error: CodeActFailure };

function checkLimits(limits: CodeActLimits): CodeActLimits {
  if (
    Object.entries(limits).some(
      // Only the queue may be disabled.
      ([name, value]) => !Number.isSafeInteger(value) || value < (name === "maxQueued" ? 0 : 1),
    ) ||
    limits.maxTimeoutMs > 2 ** 31 - 1 ||
    limits.defaultTimeoutMs > limits.maxTimeoutMs
  )
    throw new RangeError("Invalid CodeAct limits");
  return Object.freeze(limits);
}

/** Share one instance across stateless requests, so that its concurrency limit applies. */
export class CodeActEngine<C = undefined> {
  readonly registry: NamespaceRegistry<C>;
  readonly limits: CodeActLimits;
  readonly #runner: CodeActRunner;
  readonly #slots: Slots;

  constructor(options: CodeActEngineOptions<C>) {
    this.registry = options.registry;
    this.limits = checkLimits({ ...DEFAULT_CODEACT_LIMITS, ...options.limits });
    this.#runner = options.runner;
    this.#slots = new Slots(this.limits.maxConcurrent, this.limits.maxQueued);
  }

  get catalogDigest(): Sha256Digest {
    return this.registry.catalogDigest;
  }
  help(query?: string): HelpResult {
    return help(this.registry, query);
  }

  /**
   * Validate and run one program, without result projection. A request waits for
   * a slot for at most its own `timeout_ms`, and then runs for at most as long.
   * Checking the program in between has a separate, fixed limit.
   */
  async run(
    request: Pick<CodeActRequest, "code" | "language" | "timeout_ms">,
    call: Pick<CodeActCall<C>, "context" | "signal">,
  ): Promise<CodeActOutcome> {
    const limits = this.limits;
    const fail = (error: CodeActFailure): CodeActOutcome => ({ ok: false, error });
    const code = request.code ?? "";
    if (!code.trim())
      return fail(failure("invalid_request", "code is empty", { invalid_field: "code" }));
    if (utf8Length(code) > limits.maxCodeBytes)
      return fail(
        failure("invalid_request", `code exceeds ${limits.maxCodeBytes} bytes`, {
          invalid_field: "code",
        }),
      );
    const timeoutMs = request.timeout_ms ?? limits.defaultTimeoutMs;
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > limits.maxTimeoutMs)
      return fail(
        failure("invalid_request", `timeout_ms must be an integer in 1..${limits.maxTimeoutMs}`, {
          invalid_field: "timeout_ms",
        }),
      );
    const refused = await this.#slots.acquire(timeoutMs, call.signal);
    if (refused !== null) return fail(refused);
    // Inside the slot, so that the queue also bounds the programs waiting for a check.
    const { root, bindings } = this.registry;
    const program = await programChecker.check({
      code,
      language: request.language ?? "ts",
      root,
      bindings,
    });
    if (!program.ok) {
      this.#slots.release();
      return fail(
        "unknown" in program ? this.registry.unknownSymbol(program.unknown) : program.error,
      );
    }
    const outcome = await this.#supervise(program.source, timeoutMs, call);
    if (!outcome.ok) return outcome;
    try {
      if (utf8Length(canonicalJson(outcome.value)) <= limits.maxResultBytes) return outcome;
    } catch {
      return fail(failure("runtime_error", "The program did not return JSON data"));
    }
    return fail(this.#tooLarge());
  }

  /**
   * Limits are enforced here rather than in the runner, so that they hold for
   * every implementation, including one that ignores its abort signal.
   */
  #supervise(
    source: string,
    timeoutMs: number,
    call: Pick<CodeActCall<C>, "context" | "signal">,
  ): Promise<CodeActOutcome> {
    const { maxCalls, maxResultBytes } = this.limits;
    const controller = new AbortController();
    const { signal } = controller;
    return new Promise((resolve) => {
      let calls = 0;
      let settled = false;
      const settle = (outcome: CodeActOutcome): void => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        call.signal?.removeEventListener("abort", cancelled);
        resolve(outcome);
        controller.abort();
      };
      const stop = (error: CodeActFailure): void => settle({ ok: false, error });
      const cancelled = (): void => stop(failure("aborted", "The request was cancelled"));
      const timer = setTimeout(
        () =>
          stop(
            failure("timeout", `The program exceeded ${timeoutMs} ms`, {
              invalid_field: "timeout_ms",
              hint: "Narrow the query or issue independent calls with Promise.all.",
            }),
          ),
        timeoutMs,
      );
      if (call.signal?.aborted === true) {
        this.#slots.release();
        return cancelled();
      }
      call.signal?.addEventListener("abort", cancelled, { once: true });
      const invoke = async (symbol: string, args: unknown): Promise<InvokeResult> => {
        if (settled) return { ok: false, error: failure("aborted", "The program has ended") };
        if (++calls > maxCalls) {
          const error = failure("call_limit", `The program exceeded ${maxCalls} SDK calls`, {
            symbol,
            hint: "Use a broader query instead of one call per item.",
          });
          stop(error);
          return { ok: false, error };
        }
        return this.registry.invoke(symbol, args, { signal, context: call.context });
      };
      const { root, bindings } = this.registry;
      Promise.resolve()
        .then(() =>
          this.#runner.run({
            source,
            root,
            bindings,
            timeoutMs,
            maxCalls,
            maxResultBytes,
            signal,
            invoke,
          }),
        )
        // A stopped program keeps its slot until the runner has let go of it.
        .finally(() => this.#slots.release())
        .then(
          (result) => settle(this.#outcome(result)),
          () => stop(failure("runner_error", "The program runner failed")),
        );
    });
  }

  #outcome(result: RunnerResult): CodeActOutcome {
    if (result.ok) return result;
    switch (result.reason) {
      case "sdk_error":
        return { ok: false, error: result.error };
      case "result_too_large":
        return { ok: false, error: this.#tooLarge() };
      case "crashed":
        return {
          ok: false,
          error: failure("runner_error", "The program ended without a result", {
            hint: "It may have exhausted memory; process less data.",
          }),
        };
      case "runtime_error": {
        // Reached through computed access, which the static check cannot see.
        const missing = /([A-Za-z_$][\w$]*\.\w+\.\w+) is not a function/u.exec(result.message)?.[1];
        return {
          ok: false,
          error: missing?.startsWith(this.registry.root + ".")
            ? this.registry.unknownSymbol(missing)
            : failure("runtime_error", result.message, {
                hint: "Check for null or missing fields and await every SDK call.",
              }),
        };
      }
    }
  }

  #tooLarge(): CodeActFailure {
    return failure("result_too_large", `The result exceeds ${this.limits.maxResultBytes} bytes`, {
      hint: "Return only the needed fields, filter, or aggregate in the program.",
    });
  }
}
