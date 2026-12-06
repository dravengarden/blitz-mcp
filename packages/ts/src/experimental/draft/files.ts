import { z } from "zod";
import { decodeBase64 } from "../../internal/data.js";
import { continuationTokenSchema, type ContinuationToken, type Outcome } from "../../types.js";
import { requirePreview, type PreviewNegotiation } from "./core.js";

export interface FileInput {
  id: string;
  name?: string | undefined;
  mimeType: string;
  size: number;
  digest?: { algorithm: "sha-256"; value: string } | undefined;
  data?: string | undefined;
}
export interface FileDescriptor {
  accept?: string[];
  maxSize?: number;
}
const fileId = z.string().min(1).max(128);
export const fileInputSchema: z.ZodType<FileInput> = z.looseObject({
  id: fileId,
  name: z.string().optional(),
  mimeType: z.string().min(1),
  size: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER),
  digest: z
    .object({ algorithm: z.literal("sha-256"), value: z.string().regex(/^[A-Za-z0-9_-]{43}$/u) })
    .optional(),
  data: z
    .string()
    .regex(/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/u)
    .optional(),
});
export function planUploads(
  files: readonly FileInput[],
  maxSize: number,
  uploadSupported: boolean,
): Outcome<
  {
    uploadIds: string[];
  },
  "invalid_file" | "duplicate_file_id" | "size_limit" | "size_mismatch" | "unsupported"
> {
  const ids = new Set<string>();
  const uploadIds: string[] = [];
  if (!Number.isSafeInteger(maxSize) || maxSize < 0) return { ok: false, reason: "size_limit" };
  for (const input of files) {
    const parsed = fileInputSchema.safeParse(input);
    if (!parsed.success) return { ok: false, reason: "invalid_file" };
    const file = parsed.data;
    if (ids.has(file.id)) return { ok: false, reason: "duplicate_file_id" };
    ids.add(file.id);
    if (file.size > maxSize) return { ok: false, reason: "size_limit" };
    if (file.data !== undefined) {
      try {
        if (decodeBase64(file.data).byteLength !== file.size)
          return { ok: false, reason: "size_mismatch" };
      } catch {
        return { ok: false, reason: "invalid_file" };
      }
    } else if (file.size > 0) {
      if (!uploadSupported) return { ok: false, reason: "unsupported" };
      uploadIds.push(file.id);
    }
  }
  return { ok: true, uploadIds };
}

export type UploadTarget = {
  fileId: string;
  credentials: "omit" | "include";
  method?: "PUT" | "POST" | undefined;
  expiresAt?: string | undefined;
  headers?: Record<string, string> | undefined;
  form?: { fields: { name: string; value: string }[]; fileField: string } | undefined;
} & ({ url: string; path?: undefined } | { path: string; url?: undefined });
const targetBase = z.looseObject({
  fileId,
  credentials: z.enum(["omit", "include"]),
  method: z.enum(["PUT", "POST"]).optional(),
  expiresAt: z.iso.datetime({ offset: true }).optional(),
  headers: z.record(z.string(), z.string()).optional(),
  form: z
    .object({
      fields: z.array(z.object({ name: z.string().min(1), value: z.string() })),
      fileField: z.string().min(1),
    })
    .optional(),
});
export const uploadTargetSchema: z.ZodType<UploadTarget> = z
  .union([
    targetBase.extend({
      url: z.url().refine((url) => /^https:\/\/[^\s]+$/u.test(url)),
      path: z.never().optional(),
    }),
    targetBase.extend({ path: z.string().regex(/^\/[^/].*$/u), url: z.never().optional() }),
  ])
  .refine((target) => target.form === undefined || target.method === "POST");
export interface UploadRequiredResult {
  resultType: "upload_required";
  uploads: UploadTarget[];
  requestState: ContinuationToken;
}
export const uploadRequiredSchema: z.ZodType<UploadRequiredResult> = z.looseObject({
  resultType: z.literal("upload_required"),
  uploads: z.array(uploadTargetSchema).min(1),
  requestState: continuationTokenSchema,
});
export function uploadRequired(
  negotiated: PreviewNegotiation,
  requestState: ContinuationToken,
  uploads: UploadTarget[],
): UploadRequiredResult {
  requirePreview(negotiated, "io.modelcontextprotocol/files");
  return uploadRequiredSchema.parse({ resultType: "upload_required", requestState, uploads });
}
