import { createHash } from "node:crypto";

const OP_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;
const DOMAIN_RE = /^[a-z][a-z0-9_.-]{0,63}$/;

export class WriteError extends Error {
  constructor(code, hint, { retryable = false, retryAfterMs = undefined } = {}) {
    super(hint || code);
    this.name = "WriteError";
    this.code = code;
    this.hint = hint;
    this.retryable = retryable;
    this.retryAfterMs = retryAfterMs;
  }
}

export function parseOperationId(raw) {
  if (typeof raw !== "string" || !OP_ID_RE.test(raw)) {
    throw new WriteError(
      "invalid_argument",
      "operation must be 1..=128 ASCII characters from [A-Za-z0-9._:-]",
    );
  }
  return raw;
}

export function validateDomain(raw) {
  if (typeof raw !== "string" || !DOMAIN_RE.test(raw)) {
    throw new WriteError(
      "invalid_argument",
      "domain must be 1..=64 lowercase ASCII characters starting with [a-z]",
    );
  }
  return raw;
}

function u64be(n) {
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64BE(BigInt(n));
  return buf;
}

export function operationFingerprint(scopeKey, domain, kind, target, canonicalPayload) {
  const h = createHash("sha256");
  for (const part of [scopeKey, domain ?? "", kind, target]) {
    const b = Buffer.from(part, "utf8");
    h.update(u64be(b.length));
    h.update(b);
  }
  const payload =
    typeof canonicalPayload === "string"
      ? Buffer.from(canonicalPayload, "utf8")
      : Buffer.from(canonicalPayload);
  h.update(u64be(payload.length));
  h.update(payload);
  return `sha256:${h.digest("hex")}`;
}

export class MemoryReceiptStore {
  constructor() {
    this.#records = new Map();
  }

  #records;

  #key(scopeKey, domain, operation) {
    return `${scopeKey}\0${domain ?? ""}\0${operation}`;
  }

  claim(scopeKey, domain, operation, fingerprint) {
    const k = this.#key(scopeKey, domain, operation);
    const existing = this.#records.get(k);
    if (!existing) {
      this.#records.set(k, {
        operation,
        domain: domain ?? null,
        fingerprint,
        status: "pending",
        recordedAtMs: Date.now(),
      });
      return { kind: "claimed" };
    }
    if (existing.fingerprint !== fingerprint) {
      throw new WriteError(
        "operation_conflict",
        "operation ID was already used with different inputs",
      );
    }
    if (existing.status === "pending") return { kind: "in_flight", record: existing };
    if (existing.status === "committed") return { kind: "already_committed", record: existing };
    return { kind: "already_aborted", record: existing };
  }

  commit(scopeKey, domain, operation, value) {
    const k = this.#key(scopeKey, domain, operation);
    const rec = this.#records.get(k);
    if (!rec) throw new WriteError("backend_error", "missing pending claim");
    if (rec.status !== "pending") return rec;
    rec.status = "committed";
    rec.value = value;
    rec.recordedAtMs = Date.now();
    return rec;
  }

  abort(scopeKey, domain, operation, error) {
    const k = this.#key(scopeKey, domain, operation);
    const rec = this.#records.get(k);
    if (!rec) throw new WriteError("backend_error", "missing pending claim");
    if (rec.status !== "pending") return rec;
    rec.status = "aborted";
    rec.error = error;
    rec.recordedAtMs = Date.now();
    return rec;
  }

  get(scopeKey, domain, operation) {
    const rec = this.#records.get(this.#key(scopeKey, domain, operation));
    if (!rec) {
      return {
        operation,
        domain: domain ?? null,
        status: "unknown",
        recordedAtMs: Date.now(),
      };
    }
    return rec;
  }
}
