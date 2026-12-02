export declare const MAX_BYTES: number;
export declare const MAX_DEPTH: number;
export declare const INT53: bigint;

export type Grammar = "int53" | "decimal_string" | "id_string" | "protocol_number";

export declare class RejectError extends Error {
  code: string;
  path: string;
  constructor(code: string, path?: string);
}

export declare function ingest(
  raw: string | Uint8Array,
  numeric?: Record<string, Grammar>,
): Record<string, unknown>;

export declare function jcs(value: unknown): string;

export declare function digest(
  operation: string,
  args: Record<string, unknown>,
  expected?: unknown,
): string;
