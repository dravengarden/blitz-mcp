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
  // Native validation of a grammar-declared pointer holding a non-grammar
  // value kind (mirrors the broker's check).
  "invalid_argument",
]);
const MAX_PATH = 512;
const MAX_DEPTH = 64;
const MAX_LOGS = 4096;
const encoder = new TextEncoder();

/** Nesting depth of JSON text, scanned before parsing allocates a tree. */
function depthOf(text) {
  let depth = 0;
  let max = 0;
  let inString = false;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (inString) {
      if (c === 92) i++; // backslash: skip the escaped character
      else if (c === 34) inString = false;
    } else if (c === 34) inString = true;
    else if (c === 91 || c === 123) max = Math.max(max, ++depth);
    else if (c === 93 || c === 125) depth--;
  }
  return max;
}

/**
 * Depth of a parsed value counting scalar leaves (a scalar is depth 1),
 * matching the broker's result depth; iterative, and stops past `max`.
 */
function valueDepthWithin(value, max) {
  const stack = [[value, 1]];
  while (stack.length > 0) {
    const [v, d] = stack.pop();
    if (d > max) return false;
    if (v !== null && typeof v === "object") {
      const children = Array.isArray(v) ? v : Object.values(v);
      for (let i = 0; i < children.length; i++) stack.push([children[i], d + 1]);
    }
  }
  return true;
}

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

const fail = (code, path = null) => ({ ok: false, code, path });

export default {
  async test(_ctrl, env) {
    let envelope;
    try {
      const res = await env.PROGRAM.fetch("http://program/run");
      const text = await readBounded(res.body, Number(env.MAX_ENVELOPE));
      if (text === null || depthOf(text) > MAX_DEPTH + 1) {
        envelope = fail("result_too_large");
      } else {
        const p = JSON.parse(text);
        if (
          p &&
          p.ok === true &&
          Object.hasOwn(p, "value") &&
          (Object.keys(p).length === 2 ||
            (Object.keys(p).length === 3 &&
              Object.hasOwn(p, "logs") &&
              typeof p.logs === "string" &&
              p.logs.isWellFormed() &&
              encoder.encode(p.logs).length <= MAX_LOGS))
        ) {
          // The text pre-scan bounds containers; the payload bound also
          // counts scalar leaves.
          if (!valueDepthWithin(p.value, MAX_DEPTH)) {
            envelope = fail("result_too_large");
          } else if (Object.hasOwn(p, "logs") && p.logs.length > 0) {
            envelope = { ok: true, value: p.value, logs: p.logs };
          } else {
            envelope = { ok: true, value: p.value };
          }
        } else if (p && p.ok === false && typeof p.code === "string") {
          let code = /^[a-z][a-z0-9_]{0,39}$/.test(p.code) ? p.code : "program_error";
          if (!PROGRAM_CODES.has(code)) {
            const q = await (await env.GATEWAY.fetch(`http://gateway/issued?code=${encodeURIComponent(code)}`)).json();
            if (q.issued !== true) code = "program_error";
          }
          // The core renders the public path from the manifest schema.
          // Ill-formed Unicode would make the envelope unparseable upstream.
          const path =
            typeof p.path === "string" && p.path.length <= MAX_PATH && p.path.isWellFormed() ? p.path : null;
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
