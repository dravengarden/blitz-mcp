import type { Resource } from "@modelcontextprotocol/server";
import type { FileContents } from "../../resources.js";
import type { CacheHint, Outcome, ResourceUri } from "../../types.js";

export type RevisionPrecondition =
  | { ifMatch: string; ifNoneMatch?: never }
  | { ifNoneMatch: "*"; ifMatch?: never };
export interface FilesystemCheck {
  method: string;
  currentRevision: string | null;
  ifMatch?: string;
  ifNoneMatch?: string;
}
export function checkRevision(
  input: FilesystemCheck,
): Outcome<
  Record<never, never>,
  "unsupported" | "invalid_precondition" | "already_exists" | "not_found" | "revision_mismatch"
> {
  if (input.method !== "resources/write" && input.method !== "resources/delete")
    return { ok: false, reason: "unsupported" };
  const match = input.ifMatch !== undefined;
  const none = input.ifNoneMatch !== undefined;
  if (
    match === none ||
    (match && input.ifMatch === "") ||
    (none && (input.ifNoneMatch !== "*" || input.method === "resources/delete"))
  )
    return { ok: false, reason: "invalid_precondition" };
  if (none)
    return input.currentRevision === null ? { ok: true } : { ok: false, reason: "already_exists" };
  if (input.currentRevision === null) return { ok: false, reason: "not_found" };
  return input.currentRevision === input.ifMatch
    ? { ok: true }
    : { ok: false, reason: "revision_mismatch" };
}
export type WriteResourceParams = RevisionPrecondition & {
  uri: ResourceUri;
  contents: FileContents & { mimeType?: string };
};
export interface DeleteResourceParams {
  uri: ResourceUri;
  ifMatch: string;
}
export type ResourceChange = { uri: ResourceUri } & (
  | { effect: "created"; revision: string; previousRevision?: never }
  | { effect: "updated"; revision: string; previousRevision: string }
  | { effect: "deleted"; previousRevision: string; revision?: never }
);
export interface StatResult extends CacheHint {
  resultType: "complete";
  resource: Resource;
  revision: string;
}
export interface WriteResult {
  resultType: "complete";
  resource: Resource;
  revision: string;
  changes: ResourceChange[];
}
export interface DeleteResult {
  resultType: "complete";
  changes: ResourceChange[];
}
