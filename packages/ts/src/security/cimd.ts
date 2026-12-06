import { z } from "zod";
import { isResourceUri, type Outcome } from "../types.js";
import { httpsUriSchema, uniqueItems } from "./common.js";

const authMethod = z.enum(["none", "private_key_jwt"]);

/** Client ID Metadata Document, draft-ietf-oauth-client-id-metadata-document-00. */
export interface CimdDraft00 {
  client_id: string;
  client_name: string;
  redirect_uris: string[];
  token_endpoint_auth_method?: "none" | "private_key_jwt" | undefined;
  client_uri?: string | undefined;
  logo_uri?: string | undefined;
  jwks_uri?: string | undefined;
  token_endpoint_auth_methods_supported?: ("none" | "private_key_jwt")[] | undefined;
}
export const cimdDraft00Schema: z.ZodType<CimdDraft00> = z.looseObject({
  client_id: z
    .string()
    .refine(
      (value) =>
        /^https:\/\/[^/@?#\s]+\/[^?#\s]*(?:\?[^#\s]*)?$/u.test(value) && isResourceUri(value),
    ),
  client_name: z.string().min(1),
  redirect_uris: z.array(z.string().refine(isResourceUri)).min(1).refine(uniqueItems),
  token_endpoint_auth_method: authMethod.optional(),
  client_uri: httpsUriSchema.optional(),
  logo_uri: httpsUriSchema.optional(),
  jwks_uri: httpsUriSchema.optional(),
  client_secret: z.never().optional(),
  client_secret_expires_at: z.never().optional(),
  token_endpoint_auth_methods_supported: z.array(authMethod).refine(uniqueItems).optional(),
});

/** Decoded outcome of a CIMD fetch performed by the host. No network access happens here. */
export interface CimdFetchOutcome {
  draft: string;
  document: unknown;
  requestedId: string;
  fetchedId: string;
  status: number;
  redirected: boolean;
}
export type CimdReason =
  | "unsupported_draft"
  | "invalid_document"
  | "identifier_mismatch"
  | "invalid_fetch";
export type CimdResult = Outcome<Record<never, never>, CimdReason>;
export type CimdPreviewValidator = (input: CimdFetchOutcome) => CimdResult;
export interface CimdOptions {
  /**
   * Explicit opt-in for other drafts, e.g. `{ "03": draft.checkCimdFetch }`
   * from `blitz-mcp/experimental/2027-03-30`. The validator decides wholesale.
   */
  previewValidators?: Readonly<Record<string, CimdPreviewValidator>> | undefined;
}

/**
 * Stable CIMD check: draft-00 only, exact identifier comparison without
 * normalization, no dot path segments, and a direct 200 response.
 */
export function checkCimdFetch(input: CimdFetchOutcome, options: CimdOptions = {}): CimdResult {
  if (input.draft !== "00") {
    const validators = options.previewValidators;
    const validator =
      validators !== undefined && Object.hasOwn(validators, input.draft)
        ? validators[input.draft]
        : undefined;
    return typeof validator === "function"
      ? validator(input)
      : { ok: false, reason: "unsupported_draft" };
  }
  const parsed = cimdDraft00Schema.safeParse(input.document);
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
  if (input.status !== 200 || input.redirected !== false)
    return { ok: false, reason: "invalid_fetch" };
  return { ok: true };
}
