// Untrusted program worker. Holds only the GATEWAY binding: no secrets, no
// broker, no terminal reporting. Native validation here is an early,
// best-effort check for well-behaved programs; the trusted gateway and the
// core re-validate everything.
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

const esc = (s) => s.replaceAll("~", "~0").replaceAll("/", "~1");
const wellFormed = (s) => s.isWellFormed();

export function validate(value, path, numeric, seen = new Set()) {
  if (value === undefined) throw new Reject("undefined", path);
  if (value === null || typeof value === "boolean") return;
  if (typeof value === "string") {
    if (!wellFormed(value)) throw new Reject("lone_surrogate", path);
    const g = grammarAt(numeric, path);
    if (g === "int53") throw new Reject("string_for_number_field", path);
    if (g === "decimal_string" && !/^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/.test(value)) throw new Reject("not_decimal_string", path);
    if (g === "id_string" && new TextEncoder().encode(value).length > 128) throw new Reject("id_too_long", path);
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
  const keys = Reflect.ownKeys(value);
  if (Array.isArray(value)) {
    if (proto !== Array.prototype) throw new Reject("non_plain", path);
    const len = value.length;
    for (const key of keys) {
      if (key === "length") continue;
      if (typeof key === "symbol" || !/^(0|[1-9][0-9]*)$/.test(key) || Number(key) >= len) throw new Reject("non_plain", path);
    }
    for (let i = 0; i < len; i++) {
      const d = Object.getOwnPropertyDescriptor(value, i);
      if (d === undefined) throw new Reject("undefined", `${path}/${i}`);
      if (d.get || d.set) throw new Reject("accessor", `${path}/${i}`);
      if (!d.enumerable) throw new Reject("non_enumerable", `${path}/${i}`);
      validate(d.value, `${path}/${i}`, numeric, seen);
    }
  } else {
    if (proto !== Object.prototype && proto !== null) throw new Reject("non_plain", path);
    for (const key of keys) {
      if (typeof key === "symbol") throw new Reject("non_plain", path);
      if (!wellFormed(key)) throw new Reject("lone_surrogate", path);
      const d = Object.getOwnPropertyDescriptor(value, key);
      if (d.get || d.set) throw new Reject("accessor", `${path}/${esc(key)}`);
      if (!d.enumerable) throw new Reject("non_enumerable", `${path}/${esc(key)}`);
      validate(d.value, `${path}/${esc(key)}`, numeric, seen);
    }
  }
  seen.delete(value);
}

function buildApi(env) {
  const api = {};
  for (const op of manifest.operations) {
    const parts = op.name.split(".");
    let node = api;
    for (const p of parts.slice(0, -1)) node = node[p] ??= {};
    node[parts.at(-1)] = async (args) => {
      if (typeof args !== "object" || args === null || Array.isArray(args)) throw new Reject("arguments_not_object", "/input");
      validate(args, "/input", op.numeric);
      const res = await env.GATEWAY.fetch("http://gateway/call", {
        method: "POST",
        body: JSON.stringify({ operation: op.name, arguments: args }),
      });
      const out = await res.json();
      if (out.error) throw new Reject(out.error, out.path ?? null);
      return out.value;
    };
  }
  return Object.freeze(api);
}

export default {
  async fetch(_req, env) {
    try {
      const value = await program({ api: buildApi(env) });
      return Response.json({ ok: true, value: value === undefined ? null : value });
    } catch (e) {
      return Response.json({ ok: false, code: e instanceof Reject ? e.code : "program_error", path: e instanceof Reject ? e.path : null });
    }
  },
};
