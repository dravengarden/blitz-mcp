import { z } from "zod";
import {
  canonicalJson,
  compareStrings,
  isRecord,
  sha256,
  type Awaitable,
  type JsonValue,
  type Sha256Digest,
} from "../types.js";
import { oneLine, parameterList, typeOf } from "./declarations.js";
import { CodeActError, didYouMean, failure, type CodeActFailure } from "./errors.js";
import { toJson } from "./json.js";
import { scanProgram, type ProgramSymbols } from "./scan.js";

export interface CallContext<C> {
  /** Aborted when the program finishes, fails or exceeds its deadline. */
  readonly signal: AbortSignal;
  /** Trusted application context supplied by the host, never by the program. */
  readonly context: C;
}

export interface ReadMethodDefinition<I extends z.ZodObject, O extends z.ZodType, C> {
  /**
   * Operator assertion that the handler has no side effects. There is no write
   * variant: a mutating operation cannot be registered, and therefore cannot
   * be bound into a program.
   */
  readonly effect: "read";
  readonly summary: string;
  /** Unknown top-level keys are rejected unless the schema sets a catchall. */
  readonly input: I;
  readonly output: O;
  /** One-line canonical program, validated when the registry is built. */
  readonly example: string;
  readonly handler: (input: z.output<I>, call: CallContext<C>) => Awaitable<NoInfer<z.input<O>>>;
}

export type InvokeResult =
  | { readonly ok: true; readonly value: JsonValue }
  | { readonly ok: false; readonly error: CodeActFailure };

/** Type-erased method; construct with {@link readMethod}. */
export interface ReadMethod<C> {
  readonly effect: "read";
  readonly summary: string;
  readonly example: string;
  readonly inputSchema: Record<string, unknown>;
  readonly outputSchema: Record<string, unknown>;
  readonly invoke: (args: unknown, call: CallContext<C>) => Promise<InvokeResult>;
}

function jsonSchema(schema: z.ZodType, io: "input" | "output"): Record<string, unknown> {
  const { $schema: _dialect, ...rest } = z.toJSONSchema(schema, { io, unrepresentable: "any" });
  return toJson(rest) as Record<string, unknown>;
}

function argumentFailure(error: z.ZodError, schema: Record<string, unknown>): CodeActFailure {
  // A misspelled field also reports the correct one as missing; explain the typo.
  const issue = error.issues.find(({ code }) => code === "unrecognized_keys") ?? error.issues[0];
  if (issue === undefined) return failure("invalid_argument", "Invalid input");
  const path = issue.path.map(String);
  if (issue.code === "unrecognized_keys") {
    const key = issue.keys[0] ?? "";
    const options =
      path.length === 0 && isRecord(schema.properties)
        ? Object.keys(schema.properties).sort(compareStrings)
        : null;
    return failure("invalid_argument", "Unrecognized input field", {
      invalid_field: [...path, key].join("."),
      valid_options: options,
      hint: (options && didYouMean(key, options)) ?? "Remove the unrecognized field.",
    });
  }
  return failure("invalid_argument", issue.message, {
    invalid_field: path.length ? path.join(".") : null,
    valid_options: issue.code === "invalid_value" ? issue.values.map(String) : null,
    hint: path.length ? null : "Pass exactly one object argument.",
  });
}

/** Define one read-only SDK function with exact Zod input and output types. */
export function readMethod<I extends z.ZodObject, O extends z.ZodType, C = undefined>(
  definition: ReadMethodDefinition<I, O, C>,
): ReadMethod<C> {
  if ((definition.effect as string) !== "read")
    throw new TypeError("CodeAct programs only accept read methods");
  const schema: z.ZodObject =
    definition.input.def.catchall === undefined ? definition.input.strict() : definition.input;
  const inputSchema = jsonSchema(schema, "input");
  return {
    effect: "read",
    summary: definition.summary,
    example: definition.example,
    inputSchema,
    outputSchema: jsonSchema(definition.output, "output"),
    invoke: async (args, call) => {
      const parsed = await schema.safeParseAsync(args ?? {});
      if (!parsed.success) return { ok: false, error: argumentFailure(parsed.error, inputSchema) };
      let raw: unknown;
      try {
        // `strict()` changes only unknown-key handling, not the parsed shape.
        raw = await definition.handler(parsed.data as z.output<I>, call);
      } catch (error) {
        return {
          ok: false,
          error:
            error instanceof CodeActError
              ? error.failure
              : failure("handler_error", "The SDK function failed"),
        };
      }
      try {
        return { ok: true, value: toJson(await definition.output.parseAsync(raw)) };
      } catch {
        return {
          ok: false,
          error: failure("invalid_output", "The SDK function returned an invalid result", {
            hint: "This is a server defect; do not retry with the same input.",
          }),
        };
      }
    },
  };
}

export interface NamespaceDefinition<C> {
  readonly description: string;
  readonly methods: Readonly<Record<string, ReadMethod<C>>>;
}
export interface RegistryOptions<C> {
  /** Global identifier used by programs, e.g. `sdk` in `sdk.notes.search(...)`. */
  readonly root: string;
  readonly namespaces: Readonly<Record<string, NamespaceDefinition<C>>>;
  /** Whether an example is a valid program. Default: a check of its text without a parser. */
  readonly checkExample?: (code: string, symbols: ProgramSymbols) => boolean;
}
function scanExample(code: string, { root, bindings }: ProgramSymbols): boolean {
  return scanProgram({ code, language: "js" }, root, bindings).ok;
}

interface SymbolEntry<C> {
  readonly method: ReadMethod<C>;
  readonly signature: string;
  readonly declaration: string;
}

const reservedNames = new Set([
  ...Object.getOwnPropertyNames(Object.prototype),
  ..."prototype then arguments await break case catch class const continue debugger default delete do else enum eval export extends false finally for function if implements import in instanceof interface let new null package private protected public return static super switch this throw true try typeof var void while with yield".split(
    " ",
  ),
]);
function checkName(name: string): string {
  if (!/^[A-Za-z][A-Za-z0-9_]{0,63}$/u.test(name) || reservedNames.has(name))
    throw new TypeError("Invalid CodeAct SDK name");
  return name;
}

/** Immutable namespace registry. Its declarations and digest do not depend on definition order. */
export class NamespaceRegistry<C = undefined> {
  readonly root: string;
  readonly catalogDigest: Sha256Digest;
  /** Read bindings by namespace; the complete surface a program can reach. */
  readonly bindings: Readonly<Record<string, readonly string[]>>;
  readonly #namespaces = new Map<string, { description: string; methods: string[] }>();
  readonly #symbols = new Map<string, SymbolEntry<C>>();

  constructor(options: RegistryOptions<C>) {
    this.root = checkName(options.root);
    const sorted = <T>(record: Readonly<Record<string, T>>): [string, T][] =>
      Object.entries(record).sort(([a], [b]) => compareStrings(a, b));
    for (const [namespace, definition] of sorted(options.namespaces)) {
      checkName(namespace);
      const methods: string[] = [];
      for (const [name, method] of sorted(definition.methods)) {
        if ((method.effect as string) !== "read")
          throw new TypeError("CodeAct programs only accept read methods");
        checkName(name);
        methods.push(name);
        const type = `${parameterList(method.inputSchema)}: Promise<${typeOf(method.outputSchema)}>`;
        const symbol = `${this.root}.${namespace}.${name}`;
        this.#symbols.set(symbol, {
          method,
          signature: symbol + type,
          declaration: `  /** ${oneLine(method.summary)} */\n  function ${name}${type};\n  // ${method.example}`,
        });
      }
      if (!methods.length) throw new TypeError("A CodeAct namespace needs at least one method");
      this.#namespaces.set(namespace, { description: oneLine(definition.description), methods });
    }
    if (!this.#namespaces.size) throw new TypeError("A CodeAct registry needs a namespace");
    this.bindings = Object.freeze(
      Object.fromEntries(
        [...this.#namespaces].map(([name, { methods }]) => [name, Object.freeze([...methods])]),
      ),
    );
    const checkExample = options.checkExample ?? scanExample;
    for (const [symbol, { method }] of this.#symbols) {
      if (
        /[\r\n\u2028\u2029]/u.test(method.example) ||
        !method.example.includes(symbol + "(") ||
        !checkExample(method.example, this)
      )
        throw new TypeError(`Invalid canonical example for ${symbol}`);
    }
    this.catalogDigest = sha256(
      canonicalJson({
        version: 1,
        root: this.root,
        namespaces: [...this.#namespaces].map(([name, { description }]) => ({ name, description })),
        symbols: [...this.#symbols].map(([symbol, { method, signature }]) => ({
          symbol,
          signature,
          summary: method.summary,
          example: method.example,
          input: method.inputSchema,
          output: method.outputSchema,
        })),
      }),
    );
  }

  get namespaces(): string[] {
    return [...this.#namespaces.keys()];
  }
  get symbols(): string[] {
    return [...this.#symbols.keys()];
  }
  hasNamespace(name: string): boolean {
    return this.#namespaces.has(name);
  }
  signature(symbol: string): string | undefined {
    return this.#symbols.get(symbol)?.signature;
  }

  /** One line per namespace; use as the `index` help topic. */
  index(): string {
    return [...this.#namespaces]
      .map(([name, { description, methods }]) => `${name}(${methods.join(",")}): ${description}`)
      .join("\n");
  }

  /** Ambient declarations for a whole namespace or selected methods. */
  declarations(namespace: string, methods?: readonly string[]): string {
    const entry = this.#namespaces.get(namespace);
    if (entry === undefined) throw new TypeError("Unknown CodeAct namespace");
    const body = entry.methods
      .filter((name) => methods === undefined || methods.includes(name))
      .map((name) => this.#symbols.get(`${this.root}.${namespace}.${name}`)?.declaration ?? "");
    return `declare namespace ${this.root}.${namespace} {\n${body.join("\n")}\n}`;
  }

  unknownSymbol(symbol: string): CodeActFailure {
    const [, namespace = ""] = symbol.split(".");
    const inNamespace = this.symbols.filter((name) =>
      name.startsWith(`${this.root}.${namespace}.`),
    );
    const options = inNamespace.length
      ? inNamespace
      : this.namespaces.map((name) => `${this.root}.${name}`);
    const wanted = inNamespace.length ? symbol : `${this.root}.${namespace}`;
    return failure("unknown_symbol", `${symbol} is not part of this read-only SDK`, {
      symbol,
      valid_options: options,
      hint: didYouMean(wanted, options) ?? "Request help for a namespace to see its functions.",
    });
  }

  /** Validate and dispatch one call. Never throws. */
  async invoke(symbol: string, args: unknown, call: CallContext<C>): Promise<InvokeResult> {
    const entry = this.#symbols.get(symbol);
    if (entry === undefined) return { ok: false, error: this.unknownSymbol(symbol) };
    const result = await entry.method.invoke(args, call);
    return result.ok
      ? result
      : {
          ok: false,
          error: {
            ...result.error,
            symbol,
            expected_signature: entry.signature,
            hint: result.error.hint ?? `Example: ${entry.method.example}`,
          },
        };
  }
}
