// Trusted gateway worker: its own isolate, holding the broker binding and
// both direction secrets. Re-parses program requests from text (plain data
// only), assigns call ids in arrival order, signs requests and verifies
// signed broker replies.
const MAX_BODY = 1 << 20;
let nextCall = 0;

const enc = new TextEncoder();
const hex = (buf) => [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");

async function hmac(secret, text) {
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return hex(await crypto.subtle.sign("HMAC", key, enc.encode(text)));
}

function eq(a, b) {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

const refuse = (code) => Response.json({ error: code });

export default {
  async fetch(req, env) {
    const text = await req.text();
    if (text.length > MAX_BODY) return refuse("too_large");
    let parsed;
    try {
      parsed = JSON.parse(text);
    } catch {
      return refuse("malformed_request");
    }
    if (typeof parsed !== "object" || parsed === null || typeof parsed.operation !== "string") return refuse("malformed_request");
    const call = ++nextCall;
    const body = JSON.stringify({ call, operation: parsed.operation, arguments: parsed.arguments });
    let res;
    try {
      res = await env.BROKER.fetch("http://broker/call", { method: "POST", body, headers: { "x-blitz-mac": await hmac(env.SANDBOX_SECRET, body), "x-blitz-call": String(call) } });
    } catch {
      return refuse("runtime_unavailable");
    }
    const reply = await res.text();
    const tag = res.headers.get("x-blitz-mac") ?? "";
    if (!eq(tag, await hmac(env.HOST_SECRET, `${call}\n${reply}`))) return refuse("runtime_unavailable");
    return new Response(reply, { headers: { "content-type": "application/json" } });
  },
};
