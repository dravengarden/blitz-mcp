// Blitz sandbox shim. Runs one program, validates every value passed to a
// broker binding as a native value before serialization, and prints exactly
// one BLITZ_RESULT or BLITZ_ERROR line.
import manifest from "./operations.json";
import program from "./program.js";

const INT53 = 9007199254740991;

class Reject extends Error {
  constructor(code, path) {
    super(code);
    this.code = code;
    this.path = path;
  }
}

function grammarAt(numeric, path) {
  const have = path.split("/").slice(1);
  for (const [pattern, grammar] of Object.entries(numeric)) {
    const want = pattern.split("/").slice(1);
    if (want.length === have.length && want.every((w, i) => w === "*" || w === have[i])) return grammar;
  }
  return null;
}

function esc(s) {
  return s.replaceAll("~", "~0").replaceAll("/", "~1");
}

export function validate(value, path, numeric, seen = new Set()) {
  if (value === undefined) throw new Reject("undefined", path);
  if (value === null || typeof value === "boolean") return;
  if (typeof value === "string") {
    const g = grammarAt(numeric, path);
    if (g === "int53") throw new Reject("string_for_number_field", path);
    if (g === "decimal_string" && !/^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/.test(value)) throw new Reject("not_decimal_string", path);
    return;
  }
  if (typeof value === "number") {
    const g = grammarAt(numeric, path);
    if (g === null) throw new Reject("undeclared_number", path);
    if (g !== "int53") throw new Reject("number_for_string_field", path);
    if (!Number.isFinite(value)) throw new Reject("non_finite", path);
    if (Object.is(value, -0)) throw new Reject("negative_zero", path);
    if (!Number.isInteger(value)) throw new Reject("not_int53", path);
    if (Math.abs(value) > INT53) throw new Reject("int53_out_of_range", path);
    return;
  }
  if (typeof value === "bigint") throw new Reject("bigint", path);
  if (typeof value !== "object") throw new Reject("non_plain", path);
  if (seen.has(value)) throw new Reject("cycle", path);
  seen.add(value);
  const proto = Object.getPrototypeOf(value);
  if (Array.isArray(value)) {
    if (proto !== Array.prototype) throw new Reject("non_plain", path);
    for (let i = 0; i < value.length; i++) {
      if (!Object.prototype.hasOwnProperty.call(value, i)) throw new Reject("undefined", `${path}/${i}`);
      validate(value[i], `${path}/${i}`, numeric, seen);
    }
  } else {
    if (proto !== Object.prototype && proto !== null) throw new Reject("non_plain", path);
    for (const key of Reflect.ownKeys(value)) {
      if (typeof key === "symbol") throw new Reject("non_plain", path);
      const d = Object.getOwnPropertyDescriptor(value, key);
      if (d.get || d.set) throw new Reject("accessor", `${path}/${esc(key)}`);
      if (!d.enumerable) throw new Reject("non_enumerable", `${path}/${esc(key)}`);
      validate(d.value, `${path}/${esc(key)}`, numeric, seen);
    }
  }
  seen.delete(value);
}

function hex(buf) {
  return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function buildApi(env, state) {
  const api = {};
  for (const op of manifest.operations) {
    const parts = op.name.split(".");
    let node = api;
    for (const p of parts.slice(0, -1)) node = node[p] ??= {};
    node[parts.at(-1)] = async (args) => {
      validate(args, "/input", op.numeric);
      if (typeof args !== "object" || args === null || Array.isArray(args)) throw new Reject("arguments_not_object", "/input");
      const call = ++state.call;
      const body = JSON.stringify({ call, operation: op.name, arguments: args });
      const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(env.SECRET), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
      const tag = hex(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(body)));
      const res = await env.BROKER.fetch("http://broker/call", { method: "POST", body, headers: { "x-blitz-mac": tag } });
      const out = await res.json();
      if (out.error) throw new Reject(out.error, "/broker");
      return out.value;
    };
  }
  return Object.freeze(api);
}

export default {
  async test(_ctrl, env) {
    const state = { call: 0 };
    try {
      const value = await program({ api: buildApi(env, state) });
      console.log("BLITZ_RESULT " + env.NONCE + " " + JSON.stringify({ value: value === undefined ? null : value, calls: state.call }));
    } catch (e) {
      const code = e instanceof Reject ? e.code : "program_error";
      console.log("BLITZ_ERROR " + env.NONCE + " " + JSON.stringify({ code, path: e instanceof Reject ? e.path : null }));
    }
  },
};
