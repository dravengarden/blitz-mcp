/**
 * CodeAct over MCP: one small tool that gives a model a typed read-only SDK.
 * Adds tool registration, overflow and a default runner to `blitz-mcp/codeact/core`.
 * Opt-in: the default `blitz-mcp` entrypoint does not load it.
 */
import { z } from "zod";
import type {
  CallToolResult,
  McpServer,
  RegisteredTool,
  ServerContext,
} from "@modelcontextprotocol/server";
import { spillToolResult, type OverflowStore } from "../resources.js";
import { canonicalJson } from "../types.js";
import {
  CodeActEngine,
  type CodeActCall,
  type CodeActLimits,
  type CodeActRequest,
  type CodeActRunner,
  type NamespaceRegistry,
} from "./core.js";
import { failure, type CodeActFailure } from "./errors.js";
import { SubprocessRunner } from "./subprocess.js";

export * from "./core.js";
export { bwrapSandbox, type BwrapOptions } from "./bwrap.js";
export type { CgroupLimits } from "./cgroup.js";
export {
  SubprocessRunner,
  type RunnerCommand,
  type SubprocessRunnerOptions,
  type WrappedCommand,
} from "./subprocess.js";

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
  /** Default: {@link SubprocessRunner}, which does not contain hostile code. */
  readonly runner?: CodeActRunner;
  readonly limits?: Partial<CodeActLimits>;
  /**
   * Repeat a successful structured result as JSON text, as MCP recommends, for
   * clients that read only `content`. Default true. Disable it only when every
   * client reads `structuredContent`, to avoid sending the data twice.
   */
  readonly textContent?: boolean;
}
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

export function failureResult(error: CodeActFailure): CallToolResult {
  return {
    content: [{ type: "text", text: canonicalJson(error) }],
    structuredContent: { error },
    isError: true,
  };
}

/** The complete tool. Share one instance across stateless requests. */
export class CodeAct<C = undefined> extends CodeActEngine<C> {
  readonly #overflow: CodeActOverflow;
  readonly #textContent: boolean;

  constructor(options: CodeActOptions<C>) {
    super({
      registry: options.registry,
      runner: options.runner ?? new SubprocessRunner(),
      ...(options.limits !== undefined ? { limits: options.limits } : {}),
    });
    this.#overflow = options.overflow;
    this.#textContent = options.textContent ?? true;
    if (
      options.overflow.mode === "resource_link" &&
      (!Number.isSafeInteger(options.overflow.inlineBytes) ||
        options.overflow.inlineBytes < 0 ||
        !Number.isSafeInteger(options.overflow.ttlMs) ||
        options.overflow.ttlMs < 1)
    )
      throw new RangeError("Invalid CodeAct overflow policy");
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
      return this.#project(structuredContent);
    }
    const outcome = await this.run(request, call);
    if (!outcome.ok) return failureResult(outcome.error);
    const structuredContent = { result: outcome.value };
    if (this.#overflow.mode === "inline_bounded") return this.#project(structuredContent);
    const { store, inlineBytes, ttlMs } = this.#overflow;
    try {
      // The threshold covers the data once; the text copy is added only when it stays inline.
      const result = await spillToolResult(
        { content: [], structuredContent },
        store,
        call.principal,
        { thresholdBytes: inlineBytes, ttlMs, cacheScope: "private" },
      );
      return result.content.length ? result : this.#project(structuredContent);
    } catch {
      return failureResult(
        failure("overflow_unavailable", "The large result could not be stored", {
          hint: `Return at most ${inlineBytes} bytes.`,
        }),
      );
    }
  }

  #project(structuredContent: Record<string, unknown>): CallToolResult {
    return {
      content: this.#textContent ? [{ type: "text", text: canonicalJson(structuredContent) }] : [],
      structuredContent,
    };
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
