// Trusted runner worker: its own isolate. Invokes the program worker once,
// reads its response with a byte limit, and prints exactly one nonce-tagged
// terminal envelope that it constructs itself from a closed set of shapes.
// Broker-originated error codes are accepted only if the gateway actually
// received them from the broker during this run.
const BROKER_CODES = new Set([
  "invalid_argument", "budget_exhausted", "result_too_large", "deadline_exceeded", "backend_error",
  "not_found", "permission_denied", "capacity", "unknown_operation", "call_id_reuse", "too_large",
  "bad_auth", "malformed_request", "runtime_unavailable", "duplicate_key",
]);
const PATH = /^\/input(\/[A-Za-z0-9_*]{1,64}){0,8}$/;

async function readBounded(stream, limit) {
  if (!stream) return "";
  const reader = stream.getReader();
  const chunks = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.length;
    if (total > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  return new TextDecoder("utf-8", { fatal: true }).decode(chunks.length === 1 ? chunks[0] : new Uint8Array(chunks.flatMap((c) => [...c])));
}

const fail = (code, path = null) => ({ ok: false, code, path });

export default {
  async test(_ctrl, env) {
    let envelope;
    try {
      const res = await env.PROGRAM.fetch("http://program/run");
      const text = await readBounded(res.body, Number(env.MAX_ENVELOPE));
      if (text === null) {
        envelope = fail("result_too_large");
      } else {
        const p = JSON.parse(text);
        if (p && p.ok === true && Object.hasOwn(p, "value") && Object.keys(p).length === 2) {
          envelope = { ok: true, value: p.value };
        } else if (p && p.ok === false && typeof p.code === "string") {
          let code = /^[a-z][a-z0-9_]{0,39}$/.test(p.code) ? p.code : "program_error";
          if (BROKER_CODES.has(code)) {
            const issued = await (await env.GATEWAY.fetch("http://gateway/issued")).json();
            if (!issued.includes(code)) code = "program_error";
          }
          const path = typeof p.path === "string" && PATH.test(p.path) ? p.path : null;
          envelope = fail(code, path);
        } else {
          envelope = fail("program_error");
        }
      }
    } catch {
      envelope = fail("program_error");
    }
    // JSON.stringify never emits raw newlines, so this is one line.
    console.log(`BLITZ_TERMINAL ${env.NONCE} ${JSON.stringify(envelope)}`);
  },
};
