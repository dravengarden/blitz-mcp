import { createHmac, timingSafeEqual } from "node:crypto";

export const MAX_FRAME_BYTES = 1 << 20;

export function mac(secret, body) {
  return createHmac("sha256", Buffer.from(secret)).update(Buffer.from(body)).digest();
}

export function constantTimeEq(a, b) {
  const ba = Buffer.from(a);
  const bb = Buffer.from(b);
  if (ba.length !== bb.length) return false;
  return timingSafeEqual(ba, bb);
}

function allowedFrom(body, role) {
  if (body.type === "call") return role === "sandbox";
  return (body.type === "chunk" || body.type === "end" || body.type === "fail") && role === "host";
}

export class Channel {
  constructor(generation, secrets, maxInflight) {
    this.generation = generation;
    this.secrets = {
      host: Buffer.from(secrets.host),
      sandbox: Buffer.from(secrets.sandbox),
    };
    this.maxInflight = maxInflight;
    this.nextCall = 1;
    this.calls = new Map();
    this.recorded = 0;
  }

  static checkLength(len) {
    if (!Number.isInteger(len) || len < 0 || len > MAX_FRAME_BYTES) {
      return { ok: false, refusal: "oversize" };
    }
    return { ok: true, length: len };
  }

  #inflightCount() {
    let c = 0;
    for (const s of this.calls.values()) {
      if (s.state === "open") c++;
    }
    return c;
  }

  open() {
    if (this.#inflightCount() >= this.maxInflight) {
      return { ok: false, refusal: "capacity" };
    }
    const id = this.nextCall++;
    this.calls.set(id, { state: "open", nextSeq: 0, chunks: [] });
    return { ok: true, call: id };
  }

  openAs(id) {
    if (this.calls.has(id) || id < this.nextCall) {
      return { ok: false, refusal: "id_reuse" };
    }
    if (this.#inflightCount() >= this.maxInflight) {
      return { ok: false, refusal: "capacity" };
    }
    this.nextCall = id + 1;
    this.calls.set(id, { state: "open", nextSeq: 0, chunks: [] });
    return { ok: true };
  }

  cancel(call) {
    const entry = this.calls.get(call);
    if (!entry || entry.state !== "open") return false;
    entry.state = "done";
    entry.chunks = [];
    return true;
  }

  disconnect() {
    for (const entry of this.calls.values()) {
      if (entry.state === "open") {
        entry.state = "done";
        entry.chunks = [];
      }
    }
  }

  #record(refusal) {
    this.recorded++;
    return { ok: false, refusal };
  }

  deliver(frame, rawBody, tag) {
    const secret = frame.role === "host" ? this.secrets.host : this.secrets.sandbox;
    const expected = mac(secret, rawBody);
    if (!constantTimeEq(expected, tag)) {
      return { ok: false, refusal: "bad_auth" };
    }
    if (!allowedFrom(frame.body, frame.role)) {
      return { ok: false, refusal: "wrong_role" };
    }
    if (frame.generation !== this.generation) {
      return this.#record("stale_generation");
    }
    const body = frame.body;
    if (body.type === "call") {
      const opened = this.openAs(body.call);
      if (!opened.ok) return opened;
      return { ok: true, event: { type: "accepted" } };
    }
    const entry = this.calls.get(body.call);
    if (!entry) return this.#record("unknown_call");
    if (entry.state !== "open") return this.#record("late");

    if (body.type === "chunk") {
      if (body.seq < entry.nextSeq) return { ok: false, refusal: "duplicate" };
      if (body.seq > entry.nextSeq) return { ok: false, refusal: "out_of_order" };
      entry.nextSeq++;
      entry.chunks.push(Buffer.from(body.data));
      return { ok: true, event: { type: "accepted" } };
    }
    if (body.type === "end") {
      if (body.count !== entry.nextSeq) {
        return { ok: false, refusal: "incomplete" };
      }
      entry.state = "done";
      const data = Buffer.concat(entry.chunks);
      entry.chunks = [];
      return { ok: true, event: { type: "released", call: body.call, data } };
    }
    if (body.type === "fail") {
      entry.state = "done";
      entry.chunks = [];
      return { ok: true, event: { type: "failed", call: body.call, code: body.code } };
    }
    return { ok: false, refusal: "wrong_role" };
  }
}
