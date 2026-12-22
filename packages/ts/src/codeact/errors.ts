import { z } from "zod";
import { compareStrings } from "../types.js";

/** Codes produced by this module. Handlers may add their own lower_snake_case codes. */
export type CodeActErrorCode =
  | "invalid_request"
  | "unknown_topic"
  | "unknown_symbol"
  | "invalid_argument"
  | "invalid_output"
  | "handler_error"
  | "syntax_error"
  | "unsupported_syntax"
  | "forbidden_syntax"
  | "runtime_error"
  | "timeout"
  | "call_limit"
  | "result_too_large"
  | "overflow_unavailable"
  | "aborted"
  | "busy"
  | "runner_error";

/**
 * Self-correcting error returned to the model. Every key is always present so
 * that the shape is stable; fields that do not apply are null.
 */
export interface CodeActFailure {
  readonly code: string;
  readonly symbol: string | null;
  readonly invalid_field: string | null;
  readonly message: string;
  readonly valid_options: readonly string[] | null;
  readonly expected_signature: string | null;
  readonly hint: string | null;
}

export const codeActFailureSchema: z.ZodType<CodeActFailure> = z.strictObject({
  code: z.string().regex(/^[a-z][a-z0-9_]{0,63}$/u),
  symbol: z.string().nullable(),
  invalid_field: z.string().nullable(),
  message: z.string(),
  valid_options: z.array(z.string()).nullable(),
  expected_signature: z.string().nullable(),
  hint: z.string().nullable(),
});

const MAX_TEXT = 500;
const MAX_OPTIONS = 64;

/** The first `length` code points, so that every language cuts text at the same place. */
export function firstCodePoints(value: string, length: number): string {
  // A code point is at most two UTF-16 units, which bounds the work on long input.
  return Array.from(value.slice(0, length * 2))
    .slice(0, length)
    .join("");
}

/** First line only, well-formed and length bounded: stack traces never pass through. */
export function boundedText(value: string): string {
  const line = value.toWellFormed().split(/[\r\n]/u, 1)[0] ?? "";
  return firstCodePoints(line, MAX_TEXT) === line
    ? line
    : firstCodePoints(line, MAX_TEXT - 1) + "…";
}

export function failure(
  code: CodeActErrorCode | (string & {}),
  message: string,
  fields: Partial<Omit<CodeActFailure, "code" | "message">> = {},
): CodeActFailure {
  return {
    code: /^[a-z][a-z0-9_]{0,63}$/u.test(code) ? code : "handler_error",
    symbol: fields.symbol ?? null,
    invalid_field: fields.invalid_field ?? null,
    message: boundedText(message),
    valid_options: fields.valid_options?.slice(0, MAX_OPTIONS).map(boundedText) ?? null,
    expected_signature: fields.expected_signature ?? null,
    hint: fields.hint === undefined || fields.hint === null ? null : boundedText(fields.hint),
  };
}

/**
 * Throw from a namespace handler to give the model an actionable error. Any
 * other exception is reported as a fixed `handler_error` without its message.
 */
export class CodeActError extends Error {
  readonly failure: CodeActFailure;
  constructor(
    code: string,
    message: string,
    fields: Partial<Pick<CodeActFailure, "invalid_field" | "valid_options" | "hint">> = {},
  ) {
    super(message);
    this.name = "CodeActError";
    this.failure = failure(code, message, fields);
  }
}

function distance(left: string, right: string): number {
  const a = Array.from(left);
  const b = Array.from(right);
  let row = Array.from({ length: b.length + 1 }, (_, index) => index);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) {
      next.push(
        Math.min(
          (row[j] ?? 0) + 1,
          (next[j - 1] ?? 0) + 1,
          (row[j - 1] ?? 0) + (a[i - 1] === b[j - 1] ? 0 : 1),
        ),
      );
    }
    row = next;
  }
  return row[b.length] ?? 0;
}

/** Deterministic nearest-name suggestion, or null when nothing is plausibly a typo. */
export function didYouMean(received: string, options: readonly string[]): string | null {
  const wanted = firstCodePoints(received, 128).toLowerCase();
  const ranked = options
    .map((option) => ({ option, score: distance(wanted, option.toLowerCase()) }))
    .sort((a, b) => a.score - b.score || compareStrings(a.option, b.option));
  const best = ranked[0];
  return best !== undefined && best.score <= Math.max(2, Math.floor(Array.from(wanted).length / 3))
    ? `Did you mean \`${best.option}\`?`
    : null;
}
