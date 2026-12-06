import { z } from "zod";
import type {
  McpServer,
  RegisteredResource,
  ServerContext,
  CallToolResult,
  Tool,
} from "@modelcontextprotocol/server";
import { clientHasExtension } from "./internal/data.js";
import {
  canonicalJson,
  isRecord,
  resourceUriSchema,
  utf8Length,
  type Outcome,
  type ResourceUri,
  type JsonObject,
} from "./types.js";

export const UI_EXTENSION = "io.modelcontextprotocol/ui" as const;
export const APP_MIME_TYPE = "text/html;profile=mcp-app" as const;

export interface Csp {
  connectDomains?: string[] | undefined;
  resourceDomains?: string[] | undefined;
  frameDomains?: string[] | undefined;
  baseUriDomains?: string[] | undefined;
}
const domains = z
  .array(
    z
      .string()
      .regex(/^https:\/\/[A-Za-z0-9.-]+(?::[0-9]+)?$/u)
      .refine((value) => {
        try {
          return new URL(value).hostname.length > 0;
        } catch {
          return false;
        }
      }),
  )
  .refine((values) => new Set(values).size === values.length);
export const cspSchema: z.ZodType<Csp> = z.strictObject({
  connectDomains: domains.optional(),
  resourceDomains: domains.optional(),
  frameDomains: domains.optional(),
  baseUriDomains: domains.optional(),
});
const uiUri = resourceUriSchema.refine((value) => /^ui:\/\/[^\s/?#]+(?:\/[^\s?#]+)?$/u.test(value));
const visibility = z
  .array(z.enum(["model", "app"]))
  .refine((items) => new Set(items).size === items.length);
export interface UiToolMeta {
  ui: {
    resourceUri: ResourceUri;
    visibility?: ("model" | "app")[] | undefined;
  };
}
const uiToolMetaSchema: z.ZodType<UiToolMeta> = z.looseObject({
  ui: z.looseObject({
    resourceUri: uiUri,
    visibility: visibility.optional(),
    csp: z.never().optional(),
    permissions: z.never().optional(),
  }),
});
export interface UiResource {
  uri: ResourceUri;
  mimeType: typeof APP_MIME_TYPE;
  text: string;
  _meta: { ui: { csp: Csp } };
}
export const uiResourceSchema: z.ZodType<UiResource> = z.looseObject({
  uri: uiUri,
  mimeType: z.literal(APP_MIME_TYPE),
  text: z.string(),
  blob: z.never().optional(),
  _meta: z.looseObject({ ui: z.looseObject({ csp: cspSchema }) }),
});

export function uiToolMeta(
  uri: ResourceUri,
  visibleTo: ("model" | "app")[] = ["model", "app"],
): UiToolMeta {
  return uiToolMetaSchema.parse({ ui: { resourceUri: uri, visibility: visibleTo } });
}
/** HTML is a separate resource. Domains are deny-by-default and explicit. */
export function appResource(uri: ResourceUri, html: string, csp: Csp = {}): UiResource {
  return uiResourceSchema.parse({
    uri,
    mimeType: APP_MIME_TYPE,
    text: html,
    _meta: { ui: { csp } },
  });
}

export interface UiBundle {
  tool: Pick<Tool, "name" | "inputSchema"> & { _meta: UiToolMeta };
  resource: UiResource;
  result: CallToolResult & { resultType: "complete"; structuredContent: JsonObject };
}
export function checkUiBundle(
  bundle: UiBundle,
  summaryBudgetBytes: number,
): Outcome<Record<never, never>, "invalid_ui" | "uri_mismatch" | "summary_budget" | "inline_html"> {
  if (
    !uiToolMetaSchema.safeParse(bundle.tool._meta).success ||
    !uiResourceSchema.safeParse(bundle.resource).success ||
    !bundle.tool.name ||
    bundle.tool.inputSchema.type !== "object" ||
    bundle.result.resultType !== "complete" ||
    !Array.isArray(bundle.result.content) ||
    !isRecord(bundle.result.structuredContent)
  )
    return { ok: false, reason: "invalid_ui" };
  if (bundle.tool._meta.ui.resourceUri !== bundle.resource.uri)
    return { ok: false, reason: "uri_mismatch" };
  if (
    !Number.isSafeInteger(summaryBudgetBytes) ||
    summaryBudgetBytes < 0 ||
    utf8Length(canonicalJson(bundle.result.structuredContent)) > summaryBudgetBytes
  )
    return { ok: false, reason: "summary_budget" };
  const containsHtml = (value: unknown): boolean =>
    typeof value === "string"
      ? value.includes(bundle.resource.text)
      : Array.isArray(value)
        ? value.some(containsHtml)
        : isRecord(value) && Object.values(value).some(containsHtml);
  if (bundle.resource.text && containsHtml(bundle.result))
    return { ok: false, reason: "inline_html" };
  return { ok: true };
}
export function appResult(
  summary: JsonObject,
  text: string,
  summaryBudgetBytes: number,
): UiBundle["result"] {
  if (
    !Number.isSafeInteger(summaryBudgetBytes) ||
    summaryBudgetBytes < 0 ||
    utf8Length(canonicalJson(summary)) > summaryBudgetBytes
  )
    throw new RangeError("UI summary byte limit exceeded");
  return { resultType: "complete", content: [{ type: "text", text }], structuredContent: summary };
}

export function appBundle(
  tool: UiBundle["tool"],
  resource: UiResource,
  summary: JsonObject,
  text: string,
  budget: number,
): UiBundle {
  const bundle = { tool, resource, result: appResult(summary, text, budget) };
  const outcome = checkUiBundle(bundle, budget);
  if (!outcome.ok) throw new TypeError(outcome.reason);
  return bundle;
}

/** Explicitly install the UI extension and register an app's resource. */
export function registerAppResource(
  server: McpServer,
  name: string,
  resource: UiResource,
): RegisteredResource {
  const valid = uiResourceSchema.parse(resource);
  server.server.registerCapabilities({ extensions: { [UI_EXTENSION]: {} } });
  return server.registerResource(
    name,
    valid.uri,
    {
      mimeType: APP_MIME_TYPE,
      _meta: valid._meta,
      cacheHint: { ttlMs: 0, cacheScope: "private" },
    },
    () => ({ contents: [valid] }),
  );
}

export function supportsApps(context: ServerContext): boolean {
  return clientHasExtension(context, UI_EXTENSION);
}
