import { z } from "zod";
import type {
  CreateMessageRequestParams,
  ElicitResult,
  ListRootsResult,
} from "@modelcontextprotocol/server";
import type { FormElicitation, UrlElicitation } from "../../tasks.js";
import { compareStrings, isResourceUri, PROTOCOL_VERSION, type Outcome } from "../../types.js";

export const PREVIEW_VERSION = "2027-03-30" as const;
export const PREVIEW_EXTENSIONS: readonly [
  "io.modelcontextprotocol/files",
  "io.modelcontextprotocol/interceptors",
  "io.modelcontextprotocol/events",
  "io.modelcontextprotocol/variants",
  "io.modelcontextprotocol/filesystems",
] = Object.freeze([
  "io.modelcontextprotocol/files",
  "io.modelcontextprotocol/interceptors",
  "io.modelcontextprotocol/events",
  "io.modelcontextprotocol/variants",
  "io.modelcontextprotocol/filesystems",
] as const);
export type PreviewExtension = (typeof PREVIEW_EXTENSIONS)[number];
export type PreviewNegotiation =
  | { protocolVersion: typeof PROTOCOL_VERSION; extensions: [] }
  | { protocolVersion: typeof PREVIEW_VERSION; extensions: PreviewExtension[] };
export interface PreviewOptions {
  preview: boolean;
  requested: readonly string[];
  peerExtensions: readonly string[];
}
export function negotiatePreview(options: PreviewOptions): PreviewNegotiation {
  if (options.preview !== true) return { protocolVersion: PROTOCOL_VERSION, extensions: [] };
  return {
    protocolVersion: PREVIEW_VERSION,
    extensions: PREVIEW_EXTENSIONS.filter(
      (extension) =>
        options.requested.includes(extension) && options.peerExtensions.includes(extension),
    ).sort(compareStrings),
  };
}
export function requirePreview(negotiated: PreviewNegotiation, extension: PreviewExtension): void {
  if (negotiated.protocolVersion !== PREVIEW_VERSION || !negotiated.extensions.includes(extension))
    throw new Error("Preview extension was not negotiated");
}

export interface PreviewMeta {
  "io.modelcontextprotocol/protocolVersion": typeof PREVIEW_VERSION;
  "io.modelcontextprotocol/clientCapabilities": {
    extensions: Partial<Record<PreviewExtension, Record<string, unknown>>>;
  };
  "io.modelcontextprotocol/server-variant"?: string;
}
/** A local preview projection only: the released SDK transport is not a draft transport. */
export function previewMeta(
  negotiated: PreviewNegotiation,
  extension: PreviewExtension,
  variant?: string,
): PreviewMeta {
  requirePreview(negotiated, extension);
  if (variant !== undefined) {
    requirePreview(negotiated, "io.modelcontextprotocol/variants");
    if (!variant) throw new TypeError("Missing variant identifier");
  }
  return {
    "io.modelcontextprotocol/protocolVersion": PREVIEW_VERSION,
    "io.modelcontextprotocol/clientCapabilities": {
      extensions: Object.fromEntries(negotiated.extensions.map((name) => [name, {}])),
    },
    ...(variant !== undefined ? { "io.modelcontextprotocol/server-variant": variant } : {}),
  };
}

type RestoredMeta<T> = Omit<T, "_meta"> & { _meta?: Record<string, unknown> };
export type DraftCreateMessageRequestParams = RestoredMeta<CreateMessageRequestParams>;
export type DraftElicitRequestFormParams = RestoredMeta<FormElicitation>;
export type DraftElicitRequestUrlParams = RestoredMeta<UrlElicitation>;
export type DraftElicitResult = RestoredMeta<ElicitResult>;
export type DraftListRootsResult = RestoredMeta<ListRootsResult>;

const https = z.url().refine((value) => /^https:\/\/[^\s]+$/u.test(value));
const authMethod = z.enum(["none", "private_key_jwt"]);
export interface CimdDraft03 {
  client_id: string;
  client_name: string;
  redirect_uris: string[];
  token_endpoint_auth_method?: "none" | "private_key_jwt" | undefined;
  client_uri?: string | undefined;
  logo_uri?: string | undefined;
  jwks_uri?: string | undefined;
}
export const cimdDraft03Schema: z.ZodType<CimdDraft03> = z.looseObject({
  client_id: https.refine((value) => /^https:\/\/[^/@?#\s]+\/[^?#\s]+(?:\?[^#\s]*)?$/u.test(value)),
  client_name: z.string().min(1),
  redirect_uris: z
    .array(z.string().refine(isResourceUri))
    .min(1)
    .refine((values) => new Set(values).size === values.length),
  token_endpoint_auth_method: authMethod.optional(),
  client_uri: https.optional(),
  logo_uri: https.optional(),
  jwks_uri: https.optional(),
  client_secret: z.never().optional(),
  client_secret_expires_at: z.never().optional(),
  token_endpoint_auth_methods_supported: z
    .array(authMethod)
    .refine((values) => new Set(values).size === values.length)
    .optional(),
});
export interface CimdFetch {
  draft: string;
  document: unknown;
  requestedId: string;
  fetchedId: string;
  status: number;
  redirected: boolean;
}
/** Validate a supplied draft-03 document/fetch outcome; never initiates fetching or OAuth. */
export function checkCimdFetch(
  input: CimdFetch,
): Outcome<
  Record<never, never>,
  "unsupported_draft" | "invalid_document" | "identifier_mismatch" | "invalid_fetch"
> {
  if (input.draft !== "03") return { ok: false, reason: "unsupported_draft" };
  const parsed = cimdDraft03Schema.safeParse(input.document);
  if (!parsed.success) return { ok: false, reason: "invalid_document" };
  const id = parsed.data.client_id;
  const rawPath = /^https:\/\/[^/]+([^?#]*)/u.exec(id)?.[1] ?? "";
  try {
    if (
      decodeURIComponent(rawPath)
        .split("/")
        .some((part) => part === "." || part === "..")
    )
      return { ok: false, reason: "invalid_document" };
  } catch {
    return { ok: false, reason: "invalid_document" };
  }
  if (id !== input.requestedId || id !== input.fetchedId)
    return { ok: false, reason: "identifier_mismatch" };
  if (input.status !== 200 || input.redirected) return { ok: false, reason: "invalid_fetch" };
  return { ok: true };
}
