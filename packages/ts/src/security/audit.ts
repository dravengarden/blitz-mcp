import { compareStrings, isRecord } from "../types.js";

export type FindingSeverity = "error" | "warning";
export type FindingCode =
  | "strict.root_type"
  | "strict.root_any_of"
  | "strict.additional_properties"
  | "strict.required"
  | "strict.unsupported_keyword"
  | "strict.external_ref"
  | "strict.missing_type"
  | "strict.depth"
  | "strict.size"
  | "strict.enum_size"
  | "strict.boolean_schema"
  | "annotations.read_only_destructive"
  | "annotations.ignored_hint"
  | "annotations.read_only_mismatch"
  | "annotations.read_only_missing"
  | "annotations.destructive_mismatch"
  | "annotations.destructive_overstated"
  | "annotations.idempotent_mismatch"
  | "annotations.idempotent_missing"
  | "annotations.open_world_overstated"
  | "annotations.open_world_mismatch"
  | "metadata.tool_name"
  | "metadata.description_missing"
  | "metadata.description_length"
  | "metadata.hidden_characters"
  | "metadata.instruction_injection"
  | "metadata.secret"
  | "metadata.property_description"
  | "metadata.skill_name"
  | "metadata.duplicate_name";

/** A static audit result. Messages are fixed text and never echo metadata. */
export interface Finding {
  code: FindingCode;
  severity: FindingSeverity;
  /** JSON Pointer-like location, e.g. `/tools/lookup/inputSchema/properties/id`. */
  path: string;
  message: string;
}

const MESSAGES: Readonly<Record<FindingCode, string>> = {
  "strict.root_type": "Root schema must be an object schema with type object.",
  "strict.root_any_of": "Root schema must not use anyOf.",
  "strict.additional_properties": "Object schema must set additionalProperties to false.",
  "strict.required": "Property must be listed in required.",
  "strict.unsupported_keyword": "Keyword is not supported by strict structured output.",
  "strict.external_ref": "Only local $ref values starting with #/ are supported.",
  "strict.missing_type": "Subschema must declare type, $ref, anyOf, allOf, enum or const.",
  "strict.depth": "Object nesting depth exceeds 10.",
  "strict.size": "Schema declares more than 5000 properties.",
  "strict.enum_size": "Enum declares more than 1000 values.",
  "strict.boolean_schema": "Boolean or non-object subschemas are not supported.",
  "annotations.read_only_destructive": "A read-only tool cannot be destructive.",
  "annotations.ignored_hint": "Destructive and idempotent hints are ignored for read-only tools.",
  "annotations.read_only_mismatch": "Tool modifies state but declares readOnlyHint.",
  "annotations.read_only_missing": "Tool does not modify state; set readOnlyHint to true.",
  "annotations.destructive_mismatch": "Tool deletes data but declares destructiveHint false.",
  "annotations.destructive_overstated": "Tool only adds data; set destructiveHint to false.",
  "annotations.idempotent_mismatch": "Tool is not idempotent but declares idempotentHint.",
  "annotations.idempotent_missing": "Tool is idempotent; set idempotentHint to true.",
  "annotations.open_world_overstated": "Tool is closed-world; set openWorldHint to false.",
  "annotations.open_world_mismatch":
    "Tool reaches external entities but declares openWorldHint false.",
  "metadata.tool_name": "Tool name must match ^[A-Za-z0-9_.-]{1,128}$.",
  "metadata.description_missing": "Description is missing.",
  "metadata.description_length": "Description exceeds 1024 characters.",
  "metadata.hidden_characters": "Metadata contains hidden or control characters.",
  "metadata.instruction_injection": "Metadata contains an instruction-injection marker.",
  "metadata.secret": "Metadata contains a secret-like value.",
  "metadata.property_description": "Input property has no description.",
  "metadata.skill_name": "Skill name must be lowercase kebab-case of at most 64 characters.",
  "metadata.duplicate_name": "Tool name is declared more than once.",
};

function finding(code: FindingCode, severity: FindingSeverity, path: string): Finding {
  return { code, severity, path, message: MESSAGES[code] };
}

function compareFindings(a: Finding, b: Finding): number {
  return (
    compareStrings(a.path, b.path) ||
    compareStrings(a.code, b.code) ||
    compareStrings(a.severity, b.severity)
  );
}

/** Sort by (path, code) and drop exact duplicates. */
function sortFindings(findings: readonly Finding[]): Finding[] {
  const sorted = [...findings].sort(compareFindings);
  return sorted.filter(
    (item, index) => index === 0 || compareFindings(item, sorted[index - 1] as Finding) !== 0,
  );
}

function segment(value: unknown): string {
  return String(value).replaceAll("~", "~0").replaceAll("/", "~1");
}

/** True when any finding is an error; useful as a CI gate. */
export function hasErrors(findings: readonly Finding[]): boolean {
  return findings.some((item) => item.severity === "error");
}

const UNSUPPORTED_KEYWORDS: readonly string[] = [
  "oneOf",
  "not",
  "if",
  "then",
  "else",
  "patternProperties",
  "unevaluatedProperties",
  "unevaluatedItems",
  "propertyNames",
  "dependentRequired",
  "dependentSchemas",
  "contains",
  "minContains",
  "maxContains",
  "minProperties",
  "maxProperties",
  "$dynamicRef",
  "$dynamicAnchor",
];
const TYPE_KEYWORDS: readonly string[] = ["type", "$ref", "anyOf", "allOf", "enum", "const"];
const MAX_DEPTH = 10;
const MAX_PROPERTIES = 5000;
const MAX_ENUM = 1000;

function isObjectSchema(schema: Record<string, unknown>): boolean {
  const type = schema.type;
  return (
    type === "object" ||
    (Array.isArray(type) && type.includes("object")) ||
    Object.hasOwn(schema, "properties")
  );
}

/**
 * Lint a JSON Schema against the portable intersection of provider
 * structured-output strict modes. Findings are sorted by (path, code).
 */
export function lintStrictSchema(schema: unknown, path = ""): Finding[] {
  const findings: Finding[] = [];
  if (!isRecord(schema)) return [finding("strict.root_type", "error", path)];
  if (schema.type !== "object") findings.push(finding("strict.root_type", "error", path));
  if (Object.hasOwn(schema, "anyOf")) findings.push(finding("strict.root_any_of", "error", path));
  let properties = 0;
  const visit = (node: unknown, at: string, parentDepth: number): void => {
    if (!isRecord(node)) {
      findings.push(finding("strict.boolean_schema", "error", at));
      return;
    }
    for (const keyword of UNSUPPORTED_KEYWORDS) {
      if (Object.hasOwn(node, keyword))
        findings.push(finding("strict.unsupported_keyword", "error", at + "/" + segment(keyword)));
    }
    if (
      Object.hasOwn(node, "$ref") &&
      !(typeof node.$ref === "string" && node.$ref.startsWith("#/"))
    )
      findings.push(finding("strict.external_ref", "error", at));
    if (!TYPE_KEYWORDS.some((keyword) => Object.hasOwn(node, keyword)))
      findings.push(finding("strict.missing_type", "error", at));
    if (Array.isArray(node.enum) && node.enum.length > MAX_ENUM)
      findings.push(finding("strict.enum_size", "error", at));
    let depth = parentDepth;
    if (isObjectSchema(node)) {
      depth += 1;
      if (depth === MAX_DEPTH + 1) findings.push(finding("strict.depth", "error", at));
      if (node.additionalProperties !== false)
        findings.push(finding("strict.additional_properties", "error", at));
    }
    if (isRecord(node.properties)) {
      const required = Array.isArray(node.required) ? node.required : [];
      for (const [name, child] of Object.entries(node.properties)) {
        properties += 1;
        const childPath = at + "/properties/" + segment(name);
        if (!required.includes(name)) findings.push(finding("strict.required", "error", childPath));
        visit(child, childPath, depth);
      }
    }
    if (Array.isArray(node.items))
      node.items.forEach((child, index) => visit(child, at + "/items/" + index, depth));
    else if (Object.hasOwn(node, "items")) visit(node.items, at + "/items", depth);
    for (const keyword of ["prefixItems", "anyOf", "allOf"]) {
      const children = node[keyword];
      if (Array.isArray(children))
        children.forEach((child, index) => visit(child, at + "/" + keyword + "/" + index, depth));
      else if (children !== undefined)
        findings.push(finding("strict.boolean_schema", "error", at + "/" + keyword));
    }
    for (const keyword of ["$defs", "definitions"]) {
      const children = node[keyword];
      if (isRecord(children)) {
        for (const [name, child] of Object.entries(children))
          visit(child, at + "/" + keyword + "/" + segment(name), depth);
      }
    }
    if (isRecord(node.additionalProperties))
      visit(node.additionalProperties, at + "/additionalProperties", depth);
  };
  visit(schema, path, 0);
  if (properties > MAX_PROPERTIES) findings.push(finding("strict.size", "error", path));
  return sortFindings(findings);
}

export interface ToolAnnotationHints {
  title?: string | undefined;
  readOnlyHint?: boolean | undefined;
  destructiveHint?: boolean | undefined;
  idempotentHint?: boolean | undefined;
  openWorldHint?: boolean | undefined;
}
/** Tool shape audited statically; structurally compatible with SDK `Tool`. */
export interface AuditedTool {
  name: string;
  title?: string | undefined;
  description?: string | undefined;
  inputSchema?: unknown;
  outputSchema?: unknown;
  annotations?: ToolAnnotationHints | undefined;
}
/** Declared actual behavior of a tool, used to cross-check its annotations. */
export interface ToolBehavior {
  writes: boolean;
  deletes: boolean;
  idempotent: boolean;
  openWorld: boolean;
}

function toolPath(tool: AuditedTool): string {
  return "/tools/" + segment(tool.name);
}

/** Cross-check MCP tool annotations (absent hints use MCP defaults) against a declared behavior. */
export function checkToolAnnotations(tool: AuditedTool, behavior?: ToolBehavior): Finding[] {
  const path = toolPath(tool) + "/annotations";
  const hints: Record<string, unknown> = isRecord(tool.annotations) ? tool.annotations : {};
  const readOnly = hints.readOnlyHint === true;
  const destructive = hints.destructiveHint;
  const idempotent = hints.idempotentHint;
  const openWorld = hints.openWorldHint;
  const findings: Finding[] = [];
  if (readOnly && destructive === true)
    findings.push(finding("annotations.read_only_destructive", "error", path));
  else if (readOnly && (typeof destructive === "boolean" || typeof idempotent === "boolean"))
    findings.push(finding("annotations.ignored_hint", "warning", path));
  if (behavior !== undefined) {
    const modifies = behavior.writes === true || behavior.deletes === true;
    if (modifies && readOnly)
      findings.push(finding("annotations.read_only_mismatch", "error", path));
    if (!modifies && !readOnly)
      findings.push(finding("annotations.read_only_missing", "warning", path));
    if (behavior.deletes === true && destructive === false)
      findings.push(finding("annotations.destructive_mismatch", "error", path));
    if (behavior.writes === true && behavior.deletes !== true && destructive !== false)
      findings.push(finding("annotations.destructive_overstated", "warning", path));
    if (modifies && behavior.idempotent !== true && idempotent === true)
      findings.push(finding("annotations.idempotent_mismatch", "error", path));
    if (modifies && behavior.idempotent === true && idempotent !== true)
      findings.push(finding("annotations.idempotent_missing", "warning", path));
    if (behavior.openWorld === false && openWorld !== false)
      findings.push(finding("annotations.open_world_overstated", "warning", path));
    if (behavior.openWorld === true && openWorld === false)
      findings.push(finding("annotations.open_world_mismatch", "error", path));
  }
  return sortFindings(findings);
}

function isHiddenCodePoint(code: number): boolean {
  return (
    (code < 0x20 && code !== 0x0a && code !== 0x09) ||
    (code >= 0x7f && code <= 0x9f) ||
    (code >= 0x200b && code <= 0x200f) ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2060 && code <= 0x2064) ||
    (code >= 0x2066 && code <= 0x2069) ||
    code === 0xfeff ||
    (code >= 0xe0000 && code <= 0xe007f)
  );
}
function hasHiddenCharacters(text: string): boolean {
  for (const char of text) {
    if (isHiddenCodePoint(char.codePointAt(0) ?? 0)) return true;
  }
  return false;
}
const INJECTION_MARKERS: readonly string[] = [
  "ignore previous instructions",
  "ignore all previous",
  "disregard previous",
  "<system>",
  "</system>",
  "<important>",
  "system prompt",
  "do not tell the user",
];
const SECRET_PATTERNS: readonly RegExp[] = [
  /AKIA[0-9A-Z]{16}/u,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/u,
  /gh[pousr]_[A-Za-z0-9]{36,}/u,
  /xox[abprs]-[A-Za-z0-9-]{10,}/u,
  /sk-[A-Za-z0-9_-]{20,}/u,
];

function contentFindings(texts: readonly string[], path: string): Finding[] {
  const findings: Finding[] = [];
  if (texts.some(hasHiddenCharacters))
    findings.push(finding("metadata.hidden_characters", "error", path));
  if (
    texts.some((text) => {
      const lower = text.toLowerCase();
      return INJECTION_MARKERS.some((marker) => lower.includes(marker));
    })
  )
    findings.push(finding("metadata.instruction_injection", "error", path));
  if (texts.some((text) => SECRET_PATTERNS.some((pattern) => pattern.test(text))))
    findings.push(finding("metadata.secret", "error", path));
  return findings;
}

/** Collect `description` and `title` strings at any depth of a JSON Schema. */
function schemaTexts(schema: unknown, into: string[]): void {
  if (Array.isArray(schema)) {
    for (const item of schema) schemaTexts(item, into);
    return;
  }
  if (!isRecord(schema)) return;
  for (const [key, value] of Object.entries(schema)) {
    if ((key === "description" || key === "title") && typeof value === "string") into.push(value);
    else schemaTexts(value, into);
  }
}

function characterLength(text: string): number {
  return Array.from(text).length;
}

function blank(value: unknown): boolean {
  return typeof value !== "string" || value.trim().length === 0;
}

/** Tool metadata hygiene: name, descriptions, hidden text, injection markers and secrets. */
export function auditToolMetadata(tool: AuditedTool): Finding[] {
  const path = toolPath(tool);
  const findings: Finding[] = [];
  if (typeof tool.name !== "string" || !/^[A-Za-z0-9_.-]{1,128}$/u.test(tool.name))
    findings.push(finding("metadata.tool_name", "error", path));
  if (blank(tool.description))
    findings.push(finding("metadata.description_missing", "warning", path));
  else if (characterLength(tool.description ?? "") > 1024)
    findings.push(finding("metadata.description_length", "warning", path));
  const texts: string[] = [];
  for (const value of [tool.name, tool.title, tool.description])
    if (typeof value === "string") texts.push(value);
  schemaTexts(tool.inputSchema, texts);
  schemaTexts(tool.outputSchema, texts);
  findings.push(...contentFindings(texts, path));
  const input = tool.inputSchema;
  if (isRecord(input) && isRecord(input.properties)) {
    for (const [name, property] of Object.entries(input.properties)) {
      if (!isRecord(property) || blank(property.description))
        findings.push(
          finding(
            "metadata.property_description",
            "warning",
            path + "/inputSchema/properties/" + segment(name),
          ),
        );
    }
  }
  return sortFindings(findings);
}

/** Skill shape audited statically; structurally compatible with `skills.Skill`. */
export interface AuditedSkill {
  uri?: string | undefined;
  frontmatter: { name?: unknown; description?: unknown };
}

function stringValues(value: unknown, into: string[]): void {
  if (typeof value === "string") into.push(value);
  else if (Array.isArray(value)) for (const item of value) stringValues(item, into);
  else if (isRecord(value)) for (const item of Object.values(value)) stringValues(item, into);
}

/** Skill metadata hygiene. Frontmatter strings are scanned at any depth. */
export function auditSkillMetadata(skill: AuditedSkill): Finding[] {
  const frontmatter: Record<string, unknown> = isRecord(skill.frontmatter) ? skill.frontmatter : {};
  const name = frontmatter.name;
  const label = typeof name === "string" && name.length > 0 ? name : (skill.uri ?? "");
  const path = "/skills/" + segment(label);
  const findings: Finding[] = [];
  if (typeof name !== "string" || name.length > 64 || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/u.test(name))
    findings.push(finding("metadata.skill_name", "error", path));
  const description = frontmatter.description;
  if (blank(description)) findings.push(finding("metadata.description_missing", "error", path));
  else if (characterLength(String(description)) > 1024)
    findings.push(finding("metadata.description_length", "error", path));
  const texts: string[] = [];
  stringValues(frontmatter, texts);
  findings.push(...contentFindings(texts, path));
  return sortFindings(findings);
}

export interface AuditToolsOptions {
  /** Declared behavior per tool name. */
  behaviors?: Readonly<Record<string, ToolBehavior>> | undefined;
  /** Also lint input and output schemas with `lintStrictSchema`. */
  strictSchemas?: boolean | undefined;
}

/** Aggregate metadata, annotation, duplicate-name and optional strict-schema checks. */
export function auditTools(
  tools: readonly AuditedTool[],
  options: AuditToolsOptions = {},
): Finding[] {
  const findings: Finding[] = [];
  const seen = new Set<string>();
  const behaviors = options.behaviors ?? {};
  for (const tool of tools) {
    const path = toolPath(tool);
    const name = String(tool.name);
    if (seen.has(name)) findings.push(finding("metadata.duplicate_name", "error", path));
    seen.add(name);
    findings.push(...auditToolMetadata(tool));
    findings.push(
      ...checkToolAnnotations(tool, Object.hasOwn(behaviors, name) ? behaviors[name] : undefined),
    );
    if (options.strictSchemas === true) {
      findings.push(...lintStrictSchema(tool.inputSchema, path + "/inputSchema"));
      if (tool.outputSchema !== undefined)
        findings.push(...lintStrictSchema(tool.outputSchema, path + "/outputSchema"));
    }
  }
  return sortFindings(findings);
}
