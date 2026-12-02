import { createHash } from "node:crypto";

export const MAX_BYTES = 1 << 20;
export const MAX_DEPTH = 64;
export const INT53 = 9007199254740991n;

const INT_RE = /^-?(0|[1-9][0-9]*)$/;
const DEC_RE = /^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/;

export class RejectError extends Error {
  constructor(code, path = "") {
    super(`${code} at ${path || "/"}`);
    this.name = "RejectError";
    this.code = code;
    this.path = path;
  }
}

class NumToken {
  constructor(token) {
    this.token = token;
  }
}

function escapePointer(seg) {
  return seg.replace(/~/g, "~0").replace(/\//g, "~1");
}

function unescapePointer(seg) {
  return seg.replace(/~1/g, "/").replace(/~0/g, "~");
}

function renderPath(segs) {
  return segs.map((s) => "/" + (typeof s === "number" ? String(s) : escapePointer(s))).join("");
}

function matchPattern(pattern, segs) {
  const want = pattern ? pattern.split("/").slice(1) : [];
  if (want.length !== segs.length) return false;
  for (let i = 0; i < want.length; i++) {
    const w = want[i];
    const h = segs[i];
    if (typeof h === "number") {
      if (w !== "*") return false;
    } else {
      if (w === "*" || unescapePointer(w) !== h) return false;
    }
  }
  return true;
}

function isHex(c) {
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 70) || (c >= 97 && c <= 102);
}

// Strict RFC 8259 recursive-descent parser preserving raw number tokens,
// rejecting duplicate object keys, lone surrogates, non-JSON constants,
// and nesting depth > MAX_DEPTH.
function parseStrictJson(text) {
  let i = 0;
  const n = text.length;

  function skipWs() {
    while (i < n) {
      const c = text.charCodeAt(i);
      if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) i++;
      else break;
    }
  }

  function parseString() {
    if (text.charCodeAt(i) !== 0x22) throw new RejectError("malformed_json");
    i++;
    let out = "";
    while (i < n) {
      const c = text.charCodeAt(i);
      if (c === 0x22) {
        i++;
        return out;
      }
      if (c < 0x20) throw new RejectError("malformed_json");
      if (c === 0x5c) {
        i++;
        if (i >= n) throw new RejectError("malformed_json");
        const esc = text.charCodeAt(i++);
        switch (esc) {
          case 0x22: out += '"'; break;
          case 0x5c: out += "\\"; break;
          case 0x2f: out += "/"; break;
          case 0x62: out += "\b"; break;
          case 0x66: out += "\f"; break;
          case 0x6e: out += "\n"; break;
          case 0x72: out += "\r"; break;
          case 0x74: out += "\t"; break;
          case 0x75: {
            if (i + 4 > n) throw new RejectError("malformed_json");
            for (let k = 0; k < 4; k++) {
              if (!isHex(text.charCodeAt(i + k))) throw new RejectError("malformed_json");
            }
            const code = parseInt(text.slice(i, i + 4), 16);
            i += 4;
            if (code >= 0xd800 && code <= 0xdbff) {
              if (i + 6 > n || text.charCodeAt(i) !== 0x5c || text.charCodeAt(i + 1) !== 0x75) {
                throw new RejectError("lone_surrogate");
              }
              for (let k = 2; k < 6; k++) {
                if (!isHex(text.charCodeAt(i + k))) throw new RejectError("malformed_json");
              }
              const low = parseInt(text.slice(i + 2, i + 6), 16);
              if (low < 0xdc00 || low > 0xdfff) throw new RejectError("lone_surrogate");
              i += 6;
              out += String.fromCharCode(code, low);
            } else if (code >= 0xdc00 && code <= 0xdfff) {
              throw new RejectError("lone_surrogate");
            } else {
              out += String.fromCharCode(code);
            }
            break;
          }
          default:
            throw new RejectError("malformed_json");
        }
      } else {
        if (c >= 0xd800 && c <= 0xdbff) {
          if (i + 1 >= n) throw new RejectError("lone_surrogate");
          const low = text.charCodeAt(i + 1);
          if (low < 0xdc00 || low > 0xdfff) throw new RejectError("lone_surrogate");
          out += text.slice(i, i + 2);
          i += 2;
        } else if (c >= 0xdc00 && c <= 0xdfff) {
          throw new RejectError("lone_surrogate");
        } else {
          out += text[i++];
        }
      }
    }
    throw new RejectError("malformed_json");
  }

  function parseNumber() {
    const start = i;
    if (text.charCodeAt(i) === 0x2d) i++;
    if (i >= n) throw new RejectError("malformed_json");
    if (text.charCodeAt(i) === 0x30) {
      i++;
    } else if (text.charCodeAt(i) >= 0x31 && text.charCodeAt(i) <= 0x39) {
      while (i < n && text.charCodeAt(i) >= 0x30 && text.charCodeAt(i) <= 0x39) i++;
    } else {
      throw new RejectError("malformed_json");
    }
    if (i < n && text.charCodeAt(i) === 0x2e) {
      i++;
      const fracStart = i;
      while (i < n && text.charCodeAt(i) >= 0x30 && text.charCodeAt(i) <= 0x39) i++;
      if (i === fracStart) throw new RejectError("malformed_json");
    }
    if (i < n && (text.charCodeAt(i) === 0x65 || text.charCodeAt(i) === 0x45)) {
      i++;
      if (i < n && (text.charCodeAt(i) === 0x2b || text.charCodeAt(i) === 0x2d)) i++;
      const expStart = i;
      while (i < n && text.charCodeAt(i) >= 0x30 && text.charCodeAt(i) <= 0x39) i++;
      if (i === expStart) throw new RejectError("malformed_json");
    }
    return new NumToken(text.slice(start, i));
  }

  function parseValue(depth) {
    skipWs();
    if (depth > MAX_DEPTH) throw new RejectError("too_deep");
    if (i >= n) throw new RejectError("malformed_json");
    const c = text.charCodeAt(i);
    if (c === 0x7b) {
      i++;
      const obj = Object.create(null);
      const seen = new Set();
      skipWs();
      if (i < n && text.charCodeAt(i) === 0x7d) {
        i++;
        return Object.assign({}, obj);
      }
      for (;;) {
        skipWs();
        if (i >= n || text.charCodeAt(i) !== 0x22) throw new RejectError("malformed_json");
        const key = parseString();
        if (seen.has(key)) throw new RejectError("duplicate_key");
        seen.add(key);
        skipWs();
        if (i >= n || text.charCodeAt(i) !== 0x3a) throw new RejectError("malformed_json");
        i++;
        const val = parseValue(depth + 1);
        obj[key] = val;
        skipWs();
        if (i >= n) throw new RejectError("malformed_json");
        const sep = text.charCodeAt(i++);
        if (sep === 0x7d) break;
        if (sep !== 0x2c) throw new RejectError("malformed_json");
      }
      return Object.assign({}, obj);
    }
    if (c === 0x5b) {
      i++;
      const arr = [];
      skipWs();
      if (i < n && text.charCodeAt(i) === 0x5d) {
        i++;
        return arr;
      }
      for (;;) {
        arr.push(parseValue(depth + 1));
        skipWs();
        if (i >= n) throw new RejectError("malformed_json");
        const sep = text.charCodeAt(i++);
        if (sep === 0x5d) break;
        if (sep !== 0x2c) throw new RejectError("malformed_json");
      }
      return arr;
    }
    if (c === 0x22) return parseString();
    if (c === 0x2d || (c >= 0x30 && c <= 0x39)) return parseNumber();
    if (text.startsWith("true", i)) { i += 4; return true; }
    if (text.startsWith("false", i)) { i += 5; return false; }
    if (text.startsWith("null", i)) { i += 4; return null; }
    if (
      text.startsWith("NaN", i) ||
      text.startsWith("Infinity", i) ||
      text.startsWith("-Infinity", i)
    ) {
      throw new RejectError("non_json_constant");
    }
    throw new RejectError("malformed_json");
  }

  const root = parseValue(1);
  skipWs();
  if (i !== n) throw new RejectError("malformed_json");
  return root;
}

function applyGrammar(value, segs, numeric) {
  let grammar = null;
  for (const [pattern, g] of Object.entries(numeric)) {
    if (matchPattern(pattern, segs)) {
      grammar = g;
      break;
    }
  }
  const isContainerOrBool =
    typeof value === "boolean" ||
    Array.isArray(value) ||
    (value !== null && typeof value === "object" && !(value instanceof NumToken));
  if (isContainerOrBool && grammar !== null) {
    throw new RejectError("invalid_argument", renderPath(segs));
  }
  if (value instanceof NumToken) {
    if (grammar === null) throw new RejectError("undeclared_number", renderPath(segs));
    if (grammar !== "int53") {
      throw new RejectError(
        grammar === "decimal_string" || grammar === "id_string"
          ? "number_for_string_field"
          : "protocol_number_not_digestible",
        renderPath(segs),
      );
    }
    const tok = value.token;
    if (!INT_RE.test(tok)) throw new RejectError("not_int53", renderPath(segs));
    if (tok === "-0") throw new RejectError("negative_zero", renderPath(segs));
    const num = BigInt(tok);
    if (num > INT53 || num < -INT53) throw new RejectError("int53_out_of_range", renderPath(segs));
    return Number(num);
  }
  if (typeof value === "string") {
    if (grammar === "decimal_string" && !DEC_RE.test(value)) {
      throw new RejectError("not_decimal_string", renderPath(segs));
    }
    if (grammar === "id_string" && Buffer.byteLength(value, "utf8") > 128) {
      throw new RejectError("id_too_long", renderPath(segs));
    }
    if (grammar === "int53") {
      throw new RejectError("string_for_number_field", renderPath(segs));
    }
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item, idx) => applyGrammar(item, [...segs, idx], numeric));
  }
  if (value !== null && typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      out[k] = applyGrammar(v, [...segs, k], numeric);
    }
    return out;
  }
  return value;
}

export function ingest(raw, numeric = {}) {
  const buf = typeof raw === "string" ? Buffer.from(raw, "utf8") : Buffer.from(raw);
  if (buf.length > MAX_BYTES) throw new RejectError("too_large");
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(buf);
  } catch {
    throw new RejectError("invalid_utf8");
  }
  const value = parseStrictJson(text);
  if (value === null || typeof value !== "object" || Array.isArray(value) || value instanceof NumToken) {
    throw new RejectError("arguments_not_object");
  }
  return applyGrammar(value, ["input"], numeric);
}

function compareUtf16(a, b) {
  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const diff = a.charCodeAt(i) - b.charCodeAt(i);
    if (diff !== 0) return diff;
  }
  return a.length - b.length;
}

export function jcs(value) {
  if (value === null) return "null";
  if (value === true) return "true";
  if (value === false) return "false";
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new TypeError("non-finite number");
    return Object.is(value, -0) ? "0" : String(value);
  }
  if (typeof value === "string") return JSON.stringify(value);
  if (Array.isArray(value)) return "[" + value.map(jcs).join(",") + "]";
  if (typeof value === "object") {
    const keys = Object.keys(value).sort(compareUtf16);
    return "{" + keys.map((k) => JSON.stringify(k) + ":" + jcs(value[k])).join(",") + "}";
  }
  throw new TypeError(`unsupported type: ${typeof value}`);
}

export function digest(operation, args, expected = undefined) {
  const body = { v: 1, operation, arguments: args };
  if (expected !== undefined) body.expected = expected;
  const hash = createHash("sha256").update(Buffer.from(jcs(body), "utf8")).digest("hex");
  return `sha256:${hash}`;
}
