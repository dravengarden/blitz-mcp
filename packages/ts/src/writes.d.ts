export type ReceiptStatus = "unknown" | "pending" | "committed" | "aborted";

export interface ReceiptRecord {
  operation: string;
  domain: string | null;
  fingerprint?: string;
  status: ReceiptStatus;
  recordedAtMs: number;
  value?: unknown;
  error?: { code: string; hint?: string; retryable?: boolean };
}

export declare class WriteError extends Error {
  code: string;
  hint: string;
  retryable: boolean;
  retryAfterMs?: number;
  constructor(
    code: string,
    hint: string,
    opts?: { retryable?: boolean; retryAfterMs?: number },
  );
}

export declare function parseOperationId(raw: string): string;
export declare function validateDomain(raw: string): string;
export declare function operationFingerprint(
  scopeKey: string,
  domain: string | null | undefined,
  kind: string,
  target: string,
  canonicalPayload: string | Uint8Array,
): string;

export declare class MemoryReceiptStore {
  claim(
    scopeKey: string,
    domain: string | null | undefined,
    operation: string,
    fingerprint: string,
  ):
    | { kind: "claimed" }
    | { kind: "in_flight"; record: ReceiptRecord }
    | { kind: "already_committed"; record: ReceiptRecord }
    | { kind: "already_aborted"; record: ReceiptRecord };
  commit(
    scopeKey: string,
    domain: string | null | undefined,
    operation: string,
    value: unknown,
  ): ReceiptRecord;
  abort(
    scopeKey: string,
    domain: string | null | undefined,
    operation: string,
    error: { code: string; hint?: string; retryable?: boolean },
  ): ReceiptRecord;
  get(
    scopeKey: string,
    domain: string | null | undefined,
    operation: string,
  ): ReceiptRecord;
}
