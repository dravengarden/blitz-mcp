import type { JsonValue } from "../types.js";

/** JSON text to data; lone surrogates (e.g. from slicing text) become U+FFFD. */
export function parseJson(text: string): JsonValue {
  const visit = (value: JsonValue): JsonValue => {
    if (typeof value === "string") return value.toWellFormed();
    if (Array.isArray(value)) return value.map(visit);
    if (typeof value !== "object" || value === null) return value;
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key.toWellFormed(), visit(item)]),
    );
  };
  return visit(JSON.parse(text) as JsonValue);
}

/** JSON projection with ordinary `JSON.stringify` semantics. */
export function toJson(value: unknown): JsonValue {
  const text = JSON.stringify(value) as string | undefined;
  return text === undefined ? null : parseJson(text);
}
