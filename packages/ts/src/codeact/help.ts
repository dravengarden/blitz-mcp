import type { Sha256Digest } from "../types.js";
import { didYouMean, failure, firstCodePoints, type CodeActFailure } from "./errors.js";
import type { NamespaceRegistry } from "./registry.js";

export interface HelpDocument {
  /** Changes exactly when the documented SDK changes; reuse cached help while it matches. */
  readonly catalog_digest: Sha256Digest;
  readonly topics: readonly string[];
  readonly text: string;
}
export type HelpResult =
  | ({ readonly ok: true } & HelpDocument)
  | { readonly ok: false; readonly error: CodeActFailure };

/**
 * `index`, a namespace, an exact symbol (`notes.search` or `sdk.notes.search`),
 * or a comma-separated batch. One unknown topic fails the batch.
 */
export function help<C>(registry: NamespaceRegistry<C>, query: string = "index"): HelpResult {
  const requested = firstCodePoints(query, 4096)
    .split(",")
    .map((topic) => topic.trim())
    .filter(Boolean);
  const topics: string[] = [];
  const whole = new Set<string>();
  const selected = new Map<string, string[]>();
  let index = requested.length === 0;
  for (const topic of requested) {
    if (topic === "index") {
      index = true;
      continue;
    }
    const prefix = registry.root + ".";
    const local = topic.startsWith(prefix) ? topic.slice(prefix.length) : topic;
    const [namespace = "", method] = local.split(".");
    if (registry.hasNamespace(local)) whole.add(local);
    else if (method !== undefined && registry.signature(prefix + local) !== undefined) {
      const methods = selected.get(namespace) ?? [];
      selected.set(namespace, [...methods, method]);
    } else {
      const options = registry.hasNamespace(namespace)
        ? registry.symbols
            .map((symbol) => symbol.slice(prefix.length))
            .filter((symbol) => symbol.startsWith(namespace + "."))
        : ["index", ...registry.namespaces];
      return {
        ok: false,
        error: failure("unknown_topic", "Unknown help topic", {
          invalid_field: "help",
          symbol: firstCodePoints(topic, 128),
          valid_options: options,
          hint: didYouMean(local, options) ?? "Use index to list all namespaces.",
        }),
      };
    }
  }
  const parts: string[] = [];
  if (index) {
    topics.push("index");
    parts.push(
      `// ${registry.root}.<namespace>.<function>(input); read-only. Send a function body and return JSON data.\n${registry.index()}`,
    );
  }
  for (const namespace of registry.namespaces) {
    const methods = selected.get(namespace);
    if (whole.has(namespace)) {
      topics.push(namespace);
      parts.push(registry.declarations(namespace));
    } else if (methods !== undefined) {
      topics.push(...[...new Set(methods)].sort().map((method) => `${namespace}.${method}`));
      parts.push(registry.declarations(namespace, methods));
    }
  }
  return {
    ok: true,
    catalog_digest: registry.catalogDigest,
    topics,
    text: parts.join("\n"),
  };
}
