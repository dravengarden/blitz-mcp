// Trusted runner worker: its own isolate. Invokes the program worker once,
// reads its response with a byte limit into one buffer, and prints exactly
// one nonce-tagged terminal envelope that it constructs itself from a closed
// set of shapes. Error codes are accepted by origin: native-validation codes
// may come from the program directly; every other code needs evidence that
// the gateway received or decided it during this run.
const PROGRAM_CODES = new Set([
  "program_error", "undefined", "non_finite", "negative_zero", "not_int53", "int53_out_of_range", "bigint",
  "non_plain", "accessor", "non_enumerable", "cycle", "undeclared_number", "number_for_string_field",
  "string_for_number_field", "not_decimal_string", "id_too_long", "lone_surrogate", "arguments_not_object",
]);
const PATH = /^\/input(\/[A-Za-z0-9_*~]{1,64}){0,8}$/;
const MAX_DEPTH = 64;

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
  const buf = new Uint8Array(total);
  let at = 0;
  for (const c of chunks) {
    buf.set(c, at);
    at += c.length;
  }
  return new TextDecoder("utf-8", { fatal: true }).decode(buf);
}

function depthWithin(v, max) {
  const stack = [[v, 1]];
  while (stack.length) {
    const [x, d] = stack.pop();
    if (d > max) return false;
    if (x && typeof x === "object") for (const y of Object.values(x)) stack.push([y, d + 1]);
  }
  return true;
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
          envelope = depthWithin(p.value, MAX_DEPTH) ? { ok: true, value: p.value } : fail("result_too_large");
        } else if (p && p.ok === false && typeof p.code === "string") {
          let code = /^[a-z][a-z0-9_]{0,39}$/.test(p.code) ? p.code : "program_error";
          if (!PROGRAM_CODES.has(code)) {
            const q = await (await env.GATEWAY.fetch(`http://gateway/issued?code=${encodeURIComponent(code)}`)).json();
            if (q.issued !== true) code = "program_error";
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
