/**
 * Opt-in CodeAct: a typed read-only SDK, on-demand declarations and a pluggable
 * program runner. Nothing here is loaded by the default `blitz-mcp` entrypoint.
 */
import { z } from "zod";
import type {
  CallToolResult,
  McpServer,
  RegisteredTool,
  ServerContext,
} from "@modelcontextprotocol/server";
import { spillToolResult, type OverflowStore } from "../resources.js";
import { canonicalJson, utf8Length, type JsonValue, type Sha256Digest } from "../types.js";
import { failure, type CodeActFailure } from "./errors.js";
import { help, type HelpResult } from "./help.js";
import { prepareProgram } from "./program.js";
import type { InvokeResult, NamespaceRegistry } from "./registry.js";
import type { CodeActRunner, RunnerResult } from "./runner.js";
import { SubprocessRunner } from "./subprocess.js";

export {
  CodeActError,
  codeActFailureSchema,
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
export {
  SubprocessRunner,
  type RunnerCommand,
  type SubprocessRunnerOptions,
} from "./subprocess.js";

export interface CodeActLimits {
  /** Used when a request omits `timeout_ms`. */
  readonly defaultTimeoutMs: number;
  readonly maxTimeoutMs: number;
  readonly maxCodeBytes: number;
  /** Maximum SDK calls per program; exceeding it ends the program. */
  readonly maxCalls: number;
  /** Hard limit on the returned JSON in either overflow mode. */
  readonly maxResultBytes: number;
}
export const DEFAULT_CODEACT_LIMITS: CodeActLimits = Object.freeze({
  defaultTimeoutMs: 10_000,
  maxTimeoutMs: 60_000,
  maxCodeBytes: 64 * 1024,
  maxCalls: 16,
  maxResultBytes: 1024 * 1024,
});

export type CodeActOverflow =
  | {
      /** Store larger results privately and return a `resource_link`. */
      readonly mode: "resource_link";
      readonly store: OverflowStore;
      readonly inlineBytes: number;
      readonly ttlMs: number;
    }
  /** Return the complete JSON up to `maxResultBytes`, for a broker that spills it itself. */
  | { readonly mode: "inline_bounded" };

export interface CodeActOptions<C> {
  readonly registry: NamespaceRegistry<C>;
  readonly overflow: CodeActOverflow;
  readonly runner?: CodeActRunner;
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

/** Deliberately small tool input; SDK documentation is fetched on demand via `help`. */
export const codeActInputSchema: z.ZodObject<{
  help: z.ZodOptional<z.ZodString>;
  code: z.ZodOptional<z.ZodString>;
  language: z.ZodOptional<z.ZodEnum<{ ts: "ts"; js: "js" }>>;
  timeout_ms: z.ZodOptional<z.ZodNumber>;
}> = z.object({
  help: z.string().optional().describe("index, or comma-separated namespaces/functions"),
  code: z.string().optional().describe("Async function body; return JSON data"),
  language: z.enum(["ts", "js"]).optional(),
  timeout_ms: z.number().optional(),
});

function checkLimits(limits: CodeActLimits): CodeActLimits {
  if (
    Object.values(limits).some((value) => !Number.isSafeInteger(value) || value < 1) ||
    limits.maxTimeoutMs > 2 ** 31 - 1 ||
    limits.defaultTimeoutMs > limits.maxTimeoutMs
  )
    throw new RangeError("Invalid CodeAct limits");
  return Object.freeze(limits);
}

export function failureResult(error: CodeActFailure): CallToolResult {
  return {
    content: [{ type: "text", text: canonicalJson(error) }],
    structuredContent: { error },
    isError: true,
  };
}

/** Transport-independent CodeAct service. Share one instance across stateless requests. */
export class CodeAct<C = undefined> {
  readonly registry: NamespaceRegistry<C>;
  readonly limits: CodeActLimits;
  readonly #runner: CodeActRunner;
  readonly #overflow: CodeActOverflow;

  constructor(options: CodeActOptions<C>) {
    this.registry = options.registry;
    this.limits = checkLimits({ ...DEFAULT_CODEACT_LIMITS, ...options.limits });
    this.#runner = options.runner ?? new SubprocessRunner();
    this.#overflow = options.overflow;
    if (
      options.overflow.mode === "resource_link" &&
      (!Number.isSafeInteger(options.overflow.inlineBytes) ||
        options.overflow.inlineBytes < 0 ||
        !Number.isSafeInteger(options.overflow.ttlMs) ||
        options.overflow.ttlMs < 1)
    )
      throw new RangeError("Invalid CodeAct overflow policy");
  }

  get catalogDigest(): Sha256Digest {
    return this.registry.catalogDigest;
  }
  help(query?: string): HelpResult {
    return help(this.registry, query);
  }

  /** Validate and run one program, without result projection. */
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
    const program = prepareProgram({ code, language: request.language ?? "ts" }, this.registry);
    if (!program.ok) return program;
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
      if (call.signal?.aborted === true) return cancelled();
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

  /** Complete tool handler: exactly one of `help` or `code`. */
  async handle(request: CodeActRequest, call: CodeActCall<C>): Promise<CallToolResult> {
    if ((request.help === undefined) === (request.code === undefined))
      return failureResult(
        failure("invalid_request", "Provide exactly one of help or code", {
          valid_options: ["help", "code"],
          hint: 'Start with {"help":"index"}.',
        }),
      );
    if (request.help !== undefined) {
      const document = this.help(request.help);
      if (!document.ok) return failureResult(document.error);
      const { ok: _ok, ...structuredContent } = document;
      return { content: [], structuredContent };
    }
    const outcome = await this.run(request, call);
    if (!outcome.ok) return failureResult(outcome.error);
    const result: CallToolResult = { content: [], structuredContent: { result: outcome.value } };
    if (this.#overflow.mode === "inline_bounded") return result;
    const { store, inlineBytes, ttlMs } = this.#overflow;
    try {
      return await spillToolResult(result, store, call.principal, {
        thresholdBytes: inlineBytes,
        ttlMs,
        cacheScope: "private",
      });
    } catch {
      return failureResult(
        failure("overflow_unavailable", "The large result could not be stored", {
          hint: `Return at most ${inlineBytes} bytes.`,
        }),
      );
    }
  }
}

export interface CodeActToolOptions<C> {
  readonly description: string;
  readonly title?: string;
  /** Resolve trusted per-request values from verified authentication state. */
  readonly resolve: (context: ServerContext) => Pick<CodeActCall<C>, "context" | "principal">;
}
/**
 * Register one read-only tool. With `resource_link` overflow, also mount the
 * store using `attachOverflowStore` from `blitz-mcp/resources`.
 */
export function registerCodeActTool<C>(
  server: McpServer,
  name: string,
  codeact: CodeAct<C>,
  options: CodeActToolOptions<C>,
): RegisteredTool {
  return server.registerTool(
    name,
    {
      description: options.description,
      ...(options.title !== undefined ? { title: options.title } : {}),
      inputSchema: codeActInputSchema,
      annotations: { readOnlyHint: true },
    },
    async (args, context) =>
      codeact.handle(args, { ...options.resolve(context), signal: context.mcpReq.signal }),
  );
}
