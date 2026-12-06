import { z } from "zod";

/** Path components are checked before being passed to any provider. */
export function safeRelative(path: string): boolean {
  return (
    !path.includes("\\") &&
    !path.includes("\u0000") &&
    path.split("/").every((part) => part !== "" && part !== "." && part !== "..")
  );
}

export function encodePath(path: string): string {
  if (!safeRelative(path)) throw new TypeError("Invalid relative path");
  return path
    .split("/")
    .map((part) =>
      encodeURIComponent(part).replace(
        /[!'()*]/gu,
        (char) => "%" + char.charCodeAt(0).toString(16).toUpperCase(),
      ),
    )
    .join("/");
}

export function decodeBase64(blob: string): Uint8Array {
  if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/u.test(blob))
    throw new TypeError("Invalid base64");
  const bytes = Buffer.from(blob, "base64");
  if (bytes.toString("base64") !== blob) throw new TypeError("Non-canonical base64");
  return bytes;
}

export type FileContents = { text: string; blob?: never } | { blob: string; text?: never };

export function contentBytes(contents: FileContents): Uint8Array {
  if (
    typeof contents.text === "string" &&
    contents.blob === undefined &&
    contents.text.isWellFormed()
  ) {
    return Buffer.from(contents.text);
  }
  if (typeof contents.blob === "string" && contents.text === undefined)
    return decodeBase64(contents.blob);
  throw new TypeError("Expected exactly one resource content representation");
}

export function strictUtf8(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
}

export const jsonObjectSchema: z.ZodType<Record<string, unknown>> = z.record(
  z.string(),
  z.unknown(),
);

/** These draft capability names are not part of the released profile. */
const deniedExtensions = new Set([
  "io.modelcontextprotocol/files",
  "io.modelcontextprotocol/interceptors",
  "io.modelcontextprotocol/events",
  "io.modelcontextprotocol/variants",
  "io.modelcontextprotocol/filesystems",
  "io.modelcontextprotocol/server-variants",
  "io.modelcontextprotocol/resource-operations",
]);

export function assertStableCapabilities(capabilities: { extensions?: object | undefined }): void {
  if (Object.keys(capabilities.extensions ?? {}).some((name) => deniedExtensions.has(name))) {
    throw new TypeError("Experimental extensions are not available on the stable protocol");
  }
}

/** Read the per-request envelope rather than trusting connection-global capabilities. */
export function clientHasExtension(
  context: import("@modelcontextprotocol/server").ServerContext,
  id: string,
): boolean {
  const envelope: unknown = context.mcpReq.envelope;
  const record = jsonObjectSchema.safeParse(envelope);
  if (!record.success) return false;
  const capabilities = jsonObjectSchema.safeParse(
    record.data["io.modelcontextprotocol/clientCapabilities"],
  );
  if (!capabilities.success) return false;
  const extensions = jsonObjectSchema.safeParse(capabilities.data.extensions);
  return extensions.success && Object.hasOwn(extensions.data, id);
}
