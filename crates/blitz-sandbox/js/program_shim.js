// Untrusted program worker. Holds only the GATEWAY binding: no secrets, no
// broker, no terminal reporting. Native validation here is an early,
// best-effort check for well-behaved programs; the trusted gateway and the
// core re-validate everything.
import manifest from "./operations.json";

const INT53 = 9007199254740991;
const MAX_LOGS = 4096;

// Intrinsics captured before any program code runs (program.js is loaded via
// dynamic import inside fetch, so even module-format top-level code cannot
// run before these captures). Validation builds an inert snapshot that is
// serialized with these, so later tampering cannot change what is sent.
const stringify = JSON.stringify;
const parseJson = JSON.parse;
const getProto = Object.getPrototypeOf;
const ownKeys = Reflect.ownKeys;
const getDesc = Object.getOwnPropertyDescriptor;
const isArray = Array.isArray;
const ArrayProto = Array.prototype;
const ObjectProto = Object.prototype;
const isFiniteNum = Number.isFinite;
const isInteger = Number.isInteger;
const objectIs = Object.is;
const encoder = new TextEncoder();
const encode = encoder.encode.bind(encoder);
const wellFormed = Function.prototype.call.bind(String.prototype.isWellFormed);
const freeze = Object.freeze;
const create = Object.create;
const toStr = String;
const keysOf = Object.keys;
// Snapshot arrays are null-prototype objects tracked here, so no
// Array.prototype hook (setters, toJSON) can observe or alter them.
const ARRAYS = new WeakSet();
const isSnapshotArray = WeakSet.prototype.has.bind(ARRAYS);
const markArray = WeakSet.prototype.add.bind(ARRAYS);

class Reject extends Error {
  constructor(code, path) {
    super(code);
    this.code = code;
    this.path = path;
  }
}

const unesc = (s) => s.replaceAll("~1", "/").replaceAll("~0", "~");

/**
 * Grammar declared for a typed segment path (as the broker matches it): a
 * number is an array index, a string an object key. A manifest `*` matches
 * array indices only, never an object key (numeric-looking or `*`). `segs`
 * is a null-prototype stack of `depth` entries (no Array hooks involved).
 */
function grammarAt(numeric, segs, depth) {
  const patterns = keysOf(numeric);
  for (let i = 0; i < patterns.length; i++) {
    const pattern = patterns[i];
    const want = pattern.split("/").slice(1);
    // Patterns are rooted at `/input`; `segs` start below it.
    if (want[0] !== "input" || want.length !== depth + 1) continue;
    let ok = true;
    for (let j = 0; j < depth && ok; j++) {
      const w = want[j + 1];
      const h = segs[j];
      ok = w === "*" ? typeof h === "number" : typeof h === "string" && unesc(w) === h;
    }
    if (ok) return numeric[pattern];
  }
  return null;
}

const esc = (s) => s.replaceAll("~", "~0").replaceAll("/", "~1");

/** Validate a native value and return an inert plain-data snapshot of it. */
export function validate(value, path, numeric, seen = new Set(), segs = create(null), depth = 0) {
  if (value === undefined) throw new Reject("undefined", path);
  if (value === null) return value;
  // A grammar-declared pointer holds only the grammar's type (or null), as
  // the broker enforces: never a boolean, array or object.
  if (typeof value === "boolean") {
    if (grammarAt(numeric, segs, depth) !== null) throw new Reject("invalid_argument", path);
    return value;
  }
  if (typeof value === "string") {
    if (!wellFormed(value)) throw new Reject("lone_surrogate", path);
    const g = grammarAt(numeric, segs, depth);
    if (g === "int53") throw new Reject("string_for_number_field", path);
    if (g === "decimal_string" && !/^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/.test(value)) throw new Reject("not_decimal_string", path);
    if (g === "id_string" && encode(value).length > 128) throw new Reject("id_too_long", path);
    return value;
  }
  if (typeof value === "number") {
    const g = grammarAt(numeric, segs, depth);
    if (g === null) throw new Reject("undeclared_number", path);
    if (g !== "int53") throw new Reject("number_for_string_field", path);
    if (!isFiniteNum(value)) throw new Reject("non_finite", path);
    if (objectIs(value, -0)) throw new Reject("negative_zero", path);
    if (!isInteger(value)) throw new Reject("not_int53", path);
    if (value > INT53 || value < -INT53) throw new Reject("int53_out_of_range", path);
    return value;
  }
  if (typeof value === "bigint") throw new Reject("bigint", path);
  if (typeof value !== "object") throw new Reject("non_plain", path);
  if (seen.has(value)) throw new Reject("cycle", path);
  seen.add(value);
  const proto = getProto(value);
  const keys = ownKeys(value);
  let out;
  if (isArray(value)) {
    if (proto !== ArrayProto) throw new Reject("non_plain", path);
    const len = getDesc(value, "length").value;
    for (let k = 0; k < keys.length; k++) {
      const key = keys[k];
      if (key === "length") continue;
      if (typeof key === "symbol" || !/^(0|[1-9][0-9]*)$/.test(key) || Number(key) >= len) throw new Reject("non_plain", path);
    }
    // A plain array at a grammar-declared pointer (after plainness checks).
    if (grammarAt(numeric, segs, depth) !== null) throw new Reject("invalid_argument", path);
    out = create(null);
    out.length = len;
    markArray(out);
    for (let i = 0; i < len; i++) {
      const d = getDesc(value, i);
      if (d === undefined) throw new Reject("undefined", `${path}/${i}`);
      if (d.get || d.set) throw new Reject("accessor", `${path}/${i}`);
      if (!d.enumerable) throw new Reject("non_enumerable", `${path}/${i}`);
      segs[depth] = i;
      out[i] = validate(d.value, `${path}/${i}`, numeric, seen, segs, depth + 1);
    }
  } else {
    if (proto !== ObjectProto && proto !== null) throw new Reject("non_plain", path);
    if (grammarAt(numeric, segs, depth) !== null) throw new Reject("invalid_argument", path);
    out = create(null);
    for (let k = 0; k < keys.length; k++) {
      const key = keys[k];
      if (typeof key === "symbol") throw new Reject("non_plain", path);
      if (!wellFormed(key)) throw new Reject("lone_surrogate", path);
      const d = getDesc(value, key);
      if (d.get || d.set) throw new Reject("accessor", `${path}/${esc(key)}`);
      if (!d.enumerable) throw new Reject("non_enumerable", `${path}/${esc(key)}`);
      // As in JSON, an undefined-valued property is simply absent.
      if (d.value === undefined) continue;
      // Null-prototype object: "__proto__" is an ordinary own key here.
      segs[depth] = key;
      out[key] = validate(d.value, `${path}/${esc(key)}`, numeric, seen, segs, depth + 1);
    }
  }
  seen.delete(value);
  return freeze(out);
}

/** Serialize a snapshot without consulting any user-modifiable hook. */
function serialize(v) {
  if (v === null) return "null";
  if (v === true) return "true";
  if (v === false) return "false";
  if (typeof v === "number") return toStr(v);
  if (typeof v === "string") return stringify(v);
  if (isSnapshotArray(v)) {
    let out = "[";
    for (let i = 0; i < v.length; i++) out += (i ? "," : "") + serialize(v[i]);
    return out + "]";
  }
  const ks = keysOf(v);
  let out = "{";
  for (let i = 0; i < ks.length; i++) out += (i ? "," : "") + stringify(ks[i]) + ":" + serialize(v[ks[i]]);
  return out + "}";
}

function buildApi(env) {
  const api = {};
  for (const op of manifest.operations) {
    const parts = op.name.split(".");
    let node = api;
    for (const p of parts.slice(0, -1)) node = node[p] ??= {};
    node[parts.at(-1)] = async (args) => {
      if (typeof args !== "object" || args === null || isArray(args)) throw new Reject("arguments_not_object", "/input");
      const snapshot = validate(args, "/input", op.numeric);
      const res = await env.GATEWAY.fetch("http://gateway/call", {
        method: "POST",
        body: `{"operation":${stringify(op.name)},"arguments":${serialize(snapshot)}}`,
      });
      const out = parseJson(await res.text());
      if (out.error) throw new Reject(out.error, out.path ?? null);
      return out.value;
    };
  }
  return Object.freeze(api);
}

const Bytes = Uint8Array;
const bytesSet = Function.prototype.call.bind(Uint8Array.prototype.set);
const bytesSubarray = Function.prototype.call.bind(Uint8Array.prototype.subarray);
const decoder = new TextDecoder("utf-8", { fatal: false });
const decode = decoder.decode.bind(decoder);
const concatLogs = () => {
  let buf = new Bytes(0);
  let used = 0;
  const append = (line) => {
    if (used >= MAX_LOGS) return;
    const prefix = used > 0 ? "\n" : "";
    const bytes = encode(prefix + line);
    const take = bytes.length <= MAX_LOGS - used ? bytes : bytesSubarray(bytes, 0, MAX_LOGS - used);
    if (take.length === 0) return;
    const next = new Bytes(used + take.length);
    bytesSet(next, buf, 0);
    bytesSet(next, take, used);
    buf = next;
    used += take.length;
  };
  const fmt = (arg) => {
    if (typeof arg === "string") return arg;
    try {
      const s = stringify(arg);
      if (s !== undefined) return s;
    } catch {
      // Fall through to String() below.
    }
    try {
      return toStr(arg);
    } catch {
      return "[unserializable]";
    }
  };
  const record = (...args) => {
    if (used >= MAX_LOGS) return;
    let line = "";
    for (let i = 0; i < args.length; i++) line += (i ? " " : "") + fmt(args[i]);
    append(line);
  };
  return {
    record,
    finish: () => {
      if (used === 0) return "";
      // Trim trailing incomplete UTF-8 sequence if truncated mid-character.
      let end = used;
      while (end > 0 && (buf[end - 1] & 0xc0) === 0x80) end--;
      if (end > 0) {
        const lead = buf[end - 1];
        const need = lead < 0x80 ? 1 : (lead & 0xe0) === 0xc0 ? 2 : (lead & 0xf0) === 0xe0 ? 3 : 4;
        if (used - (end - 1) < need) end--;
        else end = used;
      }
      const s = decode(bytesSubarray(buf, 0, end));
      return wellFormed(s) ? s : "";
    },
  };
};

export default {
  async fetch(_req, env) {
    const logger = concatLogs();
    if (typeof console === "object" && console !== null) {
      for (const m of ["log", "info", "warn", "error", "debug"]) {
        try {
          console[m] = logger.record;
        } catch {
          // Ignore non-writable console bindings.
        }
      }
    }
    try {
      const mod = await import("./program.js");
      const program = mod && mod.default;
      if (typeof program !== "function") throw new Reject("program_error", null);
      const api = buildApi(env);
      const ctx = { api };
      if (manifest.exposeTopLevel) {
        for (const k of keysOf(api)) {
          if (k !== "api" && !Object.hasOwn(ctx, k)) ctx[k] = api[k];
        }
      }
      if (typeof manifest.apiAlias === "string" && manifest.apiAlias.length > 0 && manifest.apiAlias !== "api") {
        ctx[manifest.apiAlias] = api;
      }
      const value = await program(ctx);
      const logs = logger.finish();
      const body = logs.length > 0
        ? { ok: true, value: value === undefined ? null : value, logs }
        : { ok: true, value: value === undefined ? null : value };
      return new Response(stringify(body));
    } catch (e) {
      return new Response(stringify({ ok: false, code: e instanceof Reject ? e.code : "program_error", path: e instanceof Reject ? e.path : null }));
    }
  },
};
