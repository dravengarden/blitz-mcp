import { compareStrings, isRecord } from "../types.js";

/** Compact TypeScript for the JSON Schema subset that Zod emits. */
const identifier = /^[A-Za-z_$][\w$]*$/u;

function comment(schema: Record<string, unknown>): string {
  const notes: string[] = [];
  if (typeof schema.description === "string") notes.push(schema.description);
  if (schema.type === "integer") notes.push("int");
  const range = (low: unknown, high: unknown, unit: string): void => {
    // Zod bounds integers by the safe range even when the author did not.
    const min = typeof low === "number" && low !== Number.MIN_SAFE_INTEGER ? low : undefined;
    const max = typeof high === "number" && high !== Number.MAX_SAFE_INTEGER ? high : undefined;
    if (min !== undefined || max !== undefined) notes.push(`${min ?? ""}..${max ?? ""}${unit}`);
  };
  range(schema.minimum, schema.maximum, "");
  range(schema.minLength, schema.maxLength, " chars");
  range(schema.minItems, schema.maxItems, " items");
  if (typeof schema.format === "string") notes.push(schema.format);
  if (schema.default !== undefined) notes.push("default " + JSON.stringify(schema.default));
  return notes.length ? ` /* ${oneLine(notes.join(", "))} */` : "";
}

/** Safe inside both comment styles. */
export function oneLine(value: string): string {
  return value.toWellFormed().replace(/\s+/gu, " ").replaceAll("*/", "* /").trim();
}

function union(members: readonly string[]): string {
  const unique = [...new Set(members)];
  return unique.length ? unique.join(" | ") : "never";
}

function arrayOf(item: string): string {
  return /[|&]/u.test(item) ? `(${item})[]` : `${item}[]`;
}

function objectType(schema: Record<string, unknown>): string {
  const properties = isRecord(schema.properties) ? schema.properties : {};
  const required = new Set(Array.isArray(schema.required) ? schema.required : []);
  const extra = isRecord(schema.additionalProperties)
    ? typeOf(schema.additionalProperties)
    : undefined;
  const names = Object.keys(properties).sort(
    (a, b) => Number(required.has(b)) - Number(required.has(a)) || compareStrings(a, b),
  );
  if (!names.length)
    return extra === undefined && schema.additionalProperties === false
      ? "{}"
      : `Record<string, ${extra ?? "unknown"}>`;
  const fields = names.map((name) => {
    const property = properties[name];
    const key = identifier.test(name) ? name : JSON.stringify(name);
    return (
      key +
      (required.has(name) ? ": " : "?: ") +
      typeOf(property) +
      (isRecord(property) ? comment(property) : "")
    );
  });
  // A typed index signature would conflict with differently typed properties.
  if (extra !== undefined) fields.push("[key: string]: unknown");
  return `{ ${fields.join("; ")} }`;
}

/** Unsupported or recursive constructs degrade to `unknown`, never to a wrong type. */
export function typeOf(schema: unknown): string {
  if (!isRecord(schema)) return "unknown";
  if (Object.hasOwn(schema, "const")) return JSON.stringify(schema.const);
  if (Array.isArray(schema.enum)) return union(schema.enum.map((value) => JSON.stringify(value)));
  const alternatives = schema.anyOf ?? schema.oneOf;
  if (Array.isArray(alternatives)) return union(alternatives.map(typeOf));
  if (Array.isArray(schema.allOf))
    return schema.allOf
      .map(typeOf)
      .map((member) => (member.includes("|") ? `(${member})` : member))
      .join(" & ");
  if (Array.isArray(schema.type))
    return union(schema.type.map((type: unknown) => typeOf({ ...schema, type })));
  switch (schema.type) {
    case "string":
    case "boolean":
    case "null":
      return schema.type;
    case "number":
    case "integer":
      return "number";
    case "array":
      return Array.isArray(schema.prefixItems)
        ? `[${[
            ...schema.prefixItems.map(typeOf),
            ...(isRecord(schema.items) ? [`...${arrayOf(typeOf(schema.items))}`] : []),
          ].join(", ")}]`
        : arrayOf(typeOf(schema.items));
    case "object":
      return objectType(schema);
    default:
      return "unknown";
  }
}

export function parameterList(schema: Record<string, unknown>): string {
  const required = Array.isArray(schema.required) && schema.required.length > 0;
  return `(input${required ? "" : "?"}: ${typeOf(schema)})`;
}
