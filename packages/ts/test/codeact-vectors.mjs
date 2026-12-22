import { z } from "zod";
import {
  failure,
  help,
  NamespaceRegistry,
  prepareProgram,
  readMethod,
} from "blitz-mcp/codeact/core";

/** A method whose schemas come from the vector, with validation derived from them. */
function method({ summary, example, input, output }) {
  // Only the argument cases validate; other schemas need not be importable by Zod.
  const invoke = (args, call) =>
    readMethod({
      effect: "read",
      summary,
      example,
      input: z.fromJSONSchema(input),
      output: z.unknown(),
      handler: () => null,
    }).invoke(args, call);
  return { effect: "read", summary, example, inputSchema: input, outputSchema: output, invoke };
}
function registryOf({ root, namespaces }) {
  return new NamespaceRegistry({
    root,
    namespaces: Object.fromEntries(
      Object.entries(namespaces).map(([name, { description, methods }]) => [
        name,
        {
          description,
          methods: Object.fromEntries(
            Object.entries(methods).map(([key, definition]) => [key, method(definition)]),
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

const operations = {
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
