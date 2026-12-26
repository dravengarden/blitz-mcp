import { readFileSync } from "node:fs";
import { z } from "zod";
import { SubprocessRunner } from "blitz-mcp/codeact";
import * as portable from "blitz-mcp/codeact/portable";
import { QuickJsRunner } from "blitz-mcp/codeact/quickjs";
import {
  CodeActEngine,
  failure,
  help,
  NamespaceRegistry,
  prepareProgram,
  readMethod,
} from "blitz-mcp/codeact/core";

/** A method whose schemas come from the vector, with validation derived from them. */
function method({ summary, example, input, output }, answer) {
  // Only the argument and run cases validate; other schemas need not be importable by Zod.
  const invoke = (args, call) =>
    readMethod({
      effect: "read",
      summary,
      example,
      input: z.fromJSONSchema(input),
      output: z.unknown(),
      handler: () => {
        if (answer === undefined) throw new Error("synthetic");
        return answer;
      },
    }).invoke(args, call);
  return { effect: "read", summary, example, inputSchema: input, outputSchema: output, invoke };
}
function registryOf({ root, namespaces }, answers, Registry = NamespaceRegistry) {
  return new Registry({
    root,
    namespaces: Object.fromEntries(
      Object.entries(namespaces).map(([name, { description, methods }]) => [
        name,
        {
          description,
          methods: Object.fromEntries(
            Object.entries(methods).map(([key, definition]) => [
              key,
              method(definition, answers === undefined ? null : answers[`${root}.${name}.${key}`]),
            ]),
          ),
        },
      ]),
    ),
  });
}
/** Wording that comes from a parser or schema validator is not part of the contract. */
function refusal(error) {
  const { message, ...rest } = error;
  const external =
    ["syntax_error", "unsupported_syntax"].includes(error.code) ||
    (error.code === "invalid_argument" && message !== "Unrecognized input field");
  return { ok: false, error: external ? rest : error };
}

const wasm = await WebAssembly.compile(
  readFileSync(new URL(import.meta.resolve("quickjs-wasi/quickjs.wasm"))),
);
/** Every engine that runs programs must end each vector alike. */
const engines = {
  subprocess: (registry, limits) =>
    new CodeActEngine({ registry, limits, runner: new SubprocessRunner() }),
  quickjs: (registry, limits) =>
    new portable.CodeActEngine({ registry, limits, runner: new QuickJsRunner({ wasm }) }),
};
async function runWith(name, { registry, code, answers, limits = {} }) {
  const Registry = name === "quickjs" ? portable.NamespaceRegistry : NamespaceRegistry;
  const engine = engines[name](registryOf(registry, answers, Registry), {
    ...(limits.max_calls === undefined ? {} : { maxCalls: limits.max_calls }),
    ...(limits.max_result_bytes === undefined ? {} : { maxResultBytes: limits.max_result_bytes }),
  });
  const request = { code, language: "js", timeout_ms: limits.timeout_ms };
  const outcome = await engine.run(request, { context: undefined });
  if (outcome.ok) return outcome;
  const line = /\(line (\d+)\)/u.exec(outcome.error.message)?.[1];
  const { code: reason, symbol } = outcome.error;
  return { ok: false, code: reason, line: line === undefined ? null : Number(line), symbol };
}

const operations = {
  run: async (input) => {
    const results = {};
    for (const name of Object.keys(engines)) results[name] = await runWith(name, input);
    const [first, ...others] = Object.values(results);
    const same = others.every((other) => JSON.stringify(other) === JSON.stringify(first));
    return same ? first : results;
  },
  failure: ({ code, message, fields }) => failure(code, message, fields),
  catalog: (input) => {
    let registry;
    try {
      registry = registryOf(input.registry);
    } catch {
      return { ok: false, reason: "invalid_registry" };
    }
    return {
      ok: true,
      digest: registry.catalogDigest,
      index: registry.index(),
      bindings: registry.bindings,
      signatures: registry.symbols.map((symbol) => registry.signature(symbol)),
    };
  },
  help: ({ registry, query }) => help(registryOf(registry), query),
  symbol: ({ registry, symbol }) => registryOf(registry).unknownSymbol(symbol),
  arguments: async ({ registry, symbol, args }) => {
    const call = { signal: new AbortController().signal, context: undefined };
    const result = await registryOf(registry).invoke(symbol, args, call);
    return result.ok ? { ok: true } : refusal(result.error);
  },
  program: ({ registry, language, code }) => {
    const result = prepareProgram({ code, language }, registryOf(registry));
    return result.ok ? { ok: true } : refusal(result.error);
  },
};

export async function evaluate(operation, input) {
  return operations[operation.replace("codeact.", "")](input);
}

/** A string names the vector that defines the registry. */
export function resolveRegistry(input, vectors) {
  if (typeof input.registry !== "string") return input;
  const { registry } = vectors.find(({ id }) => id === input.registry).input;
  return { ...input, registry };
}
