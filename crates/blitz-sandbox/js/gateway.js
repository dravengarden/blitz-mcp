// Trusted gateway worker: its own isolate, holding the broker binding and
// both direction secrets. It forwards the program's request bytes unchanged
// (the core performs the first strict decode), binds each request to a call
// id it issues on arrival, signs `call \n bytes`, verifies the signed reply
// over the exact reply bytes, and records broker-issued error codes so the
// runner can tell them apart from codes a program merely claims. A value
// reply carries its absolute wall-clock expiry inside the signed body; the
// gateway refuses it once that instant has passed, after receiving and
// verifying the complete body. A signed expiry header classifies a transfer
// cut off at the deadline as `deadline_exceeded`.
let nextCall = 0;
// Distinct error codes this gateway received from the broker or decided
// itself (bounded by the size of the code vocabulary).
const issued = new Set();

const enc = new TextEncoder();
const hex = (buf) => [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");

async function hmac(secret, prefix, bytes) {
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const p = enc.encode(prefix);
  const data = new Uint8Array(p.length + bytes.length);
  data.set(p, 0);
  data.set(bytes, p.length);
  return hex(await crypto.subtle.sign("HMAC", key, data));
}

function eq(a, b) {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

/** Read a body stream, stopping as soon as it exceeds `limit` bytes. */
async function readBounded(stream, limit) {
  if (!stream) return new Uint8Array(0);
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
  const out = new Uint8Array(total);
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

const refuse = (code) => {
  issued.add(code);
  return new Response(JSON.stringify({ error: code }));
};

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (url.pathname === "/issued") {
      const code = url.searchParams.get("code") ?? "";
      return new Response(JSON.stringify({ issued: issued.has(code) }));
    }
    const call = ++nextCall;
    const limit = Number(env.MAX_BODY);
    const body = await readBounded(req.body, limit);
    if (body === null) return refuse("too_large");
    let res;
    try {
      res = await env.BROKER.fetch("http://broker/call", {
        method: "POST",
        body,
        headers: { "x-blitz-call": String(call), "x-blitz-mac": await hmac(env.SANDBOX_SECRET, `${call}\n`, body) },
      });
    } catch {
      return refuse("runtime_unavailable");
    }
    // Authenticated expiry of this call, if the broker committed headers.
    const expiresText = res.headers.get("x-blitz-expires") ?? "";
    const expiresTag = res.headers.get("x-blitz-expires-mac") ?? "";
    const expires =
      /^[0-9]{1,16}$/.test(expiresText) &&
      eq(expiresTag, await hmac(env.HOST_SECRET, `${call}\n`, enc.encode(`expires ${expiresText}`)))
        ? Number(expiresText)
        : null;
    const lost = () => refuse(expires !== null && Date.now() >= expires ? "deadline_exceeded" : "runtime_unavailable");
    // Replies carry at most `limit` payload bytes plus a small envelope.
    let reply;
    try {
      reply = await readBounded(res.body, limit + 4096);
    } catch {
      return lost();
    }
    const tag = res.headers.get("x-blitz-mac") ?? "";
    if (reply === null || !eq(tag, await hmac(env.HOST_SECRET, `${call}\n`, reply))) return lost();
    let parsed;
    try {
      parsed = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(reply));
    } catch {
      return refuse("runtime_unavailable");
    }
    if (parsed === null || typeof parsed !== "object") return refuse("runtime_unavailable");
    if (Object.hasOwn(parsed, "value")) {
      // Checked after the complete body is received and verified. The
      // expiry instant itself is already expired (millisecond resolution).
      const at = parsed.expires_at_ms;
      if (typeof at !== "number" || !Number.isSafeInteger(at) || Date.now() >= at) return refuse("deadline_exceeded");
    } else if (typeof parsed.error === "string" && parsed.error.length <= 64) {
      issued.add(parsed.error);
    }
    return new Response(reply, { headers: { "content-type": "application/json" } });
  },
};
