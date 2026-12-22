import { stripTypeScriptTypes } from "node:module";
import { Script } from "node:vm";
import { failure, type CodeActErrorCode, type CodeActFailure } from "./errors.js";
import { PROGRAM_FILENAME, wrapProgram } from "./wrap.js";

export type ProgramLanguage = "ts" | "js";
export interface ProgramSource {
  readonly code: string;
  readonly language: ProgramLanguage;
}
export type PreparedProgram =
  | { readonly ok: true; readonly source: string }
  | { readonly ok: false; readonly error: CodeActFailure };

/** A checked program, or the name of an SDK symbol that does not exist. */
export type CheckedProgram = PreparedProgram | { readonly ok: false; readonly unknown: string };

/** The part of a registry needed to check symbols before execution. */
export interface ProgramSymbols {
  readonly root: string;
  readonly bindings: Readonly<Record<string, readonly string[]>>;
  unknownSymbol(symbol: string): CodeActFailure;
}

const regexKeywords = new Set(
  "return typeof case in of delete void throw new do else await yield instanceof".split(" "),
);

const lineEnd = /[\n\r\u2028\u2029]/gu;

/** Blank literal and comment contents, preserving offsets and line breaks. */
export function maskLiterals(source: string): string {
  // Two spaces keep UTF-16 offsets for characters outside the BMP.
  const text = source.replace(/[\u{10000}-\u{10ffff}]/gu, "  ");
  const out = text.split("");
  const braces: boolean[] = [];
  let last = "";
  let i = 0;
  const blank = (from: number, to: number): void => {
    for (let at = from; at < to; at++) if (out[at] !== "\n") out[at] = " ";
  };
  const template = (from: number): number => {
    let at = from;
    while (at < text.length) {
      if (text[at] === "\\") at += 2;
      else if (text[at] === "`") {
        blank(from, at);
        last = "`";
        return at + 1;
      } else if (text[at] === "$" && text[at + 1] === "{") {
        blank(from, at);
        braces.push(true);
        last = "{";
        return at + 2;
      } else at++;
    }
    blank(from, text.length);
    return text.length;
  };
  while (i < text.length) {
    const char = text[i] ?? "";
    const next = text[i + 1];
    if (/\s/u.test(char)) i++;
    else if (char === "/" && (next === "/" || next === "*")) {
      lineEnd.lastIndex = i;
      const end = next === "/" ? (lineEnd.exec(text)?.index ?? -1) : text.indexOf("*/", i + 2);
      const stop = end < 0 ? text.length : next === "/" ? end : end + 2;
      blank(i, stop);
      i = stop;
    } else if (char === "'" || char === '"') {
      let at = i + 1;
      while (at < text.length && text[at] !== char && text[at] !== "\n")
        at += text[at] === "\\" ? 2 : 1;
      blank(i + 1, Math.min(at, text.length));
      i = at + 1;
      last = char;
    } else if (char === "`") i = template(i + 1);
    else if (char === "/" && (/^[^\w$)\]}'"`]?$/u.test(last) || regexKeywords.has(last))) {
      let at = i + 1;
      let inClass = false;
      while (at < text.length && text[at] !== "\n" && (inClass || text[at] !== "/")) {
        if (text[at] === "[") inClass = true;
        else if (text[at] === "]") inClass = false;
        at += text[at] === "\\" ? 2 : 1;
      }
      blank(i + 1, Math.min(at, text.length));
      i = at + 1;
      last = "/regex/";
    } else if (/[\w$]/u.test(char)) {
      const word = /^[\w$]+/u.exec(text.slice(i, i + 256))?.[0] ?? char;
      i += word.length;
      last = word;
    } else {
      if (char === "{") braces.push(false);
      if (char === "}" && braces.pop() === true) i = template(i + 1);
      else {
        i++;
        last = char;
      }
    }
  }
  return out.join("");
}
const useSdk = "Programs can only call the SDK; they have no module, host, network or file access.";
const deniedGlobals: Readonly<Record<string, string>> = {
  import: useSdk,
  export: "Return the result instead of exporting it.",
  require: useSdk,
  process: useSdk,
  fetch: useSdk,
  WebAssembly: useSdk,
  eval: "Dynamic code generation is disabled.",
  Function: "Dynamic code generation is disabled.",
  globalThis: "Use local variables and the SDK root object.",
  console: "Return the data you need; there is no console.",
  setTimeout: "Timers are not available; await SDK calls directly.",
  setInterval: "Timers are not available; await SDK calls directly.",
};
const deniedProperties = new Set(["constructor", "__proto__"]);

function forbidden(masked: string): CodeActFailure | null {
  const report = (at: number, name: string, hint: string): CodeActFailure =>
    failure("forbidden_syntax", `${name} is not allowed (${lineAt(masked, at)})`, {
      symbol: name,
      hint,
    });
  for (const match of masked.matchAll(/\\|[A-Za-z_$][\w$]*/gu)) {
    const name = match[0];
    if (name === "\\")
      return report(match.index, "Escaped identifier", "Write identifiers without escapes.");
    if (deniedProperties.has(name))
      return report(match.index, name, "Prototype and constructor access is disabled.");
    const hint = Object.hasOwn(deniedGlobals, name) ? deniedGlobals[name] : undefined;
    if (hint === undefined) continue;
    const before = masked.slice(0, match.index).trimEnd();
    const after = masked.slice(match.index + name.length).trimStart();
    const property = before.endsWith(".") && !before.endsWith("...");
    const key = after.startsWith(":") && /[{,]$/u.test(before);
    if (!property && !key) return report(match.index, name, hint);
  }
  return null;
}

function lineAt(text: string, offset: number): string {
  return `line ${text.slice(0, offset).split("\n").length}`;
}

function parseFailure(source: string): CodeActFailure | null {
  // Both forms must parse, so a program cannot close the wrapper that holds it.
  for (const wrapped of [wrapProgram(source), `async function program() {\n${source}\n}`]) {
    try {
      new Script(wrapped, { filename: PROGRAM_FILENAME, lineOffset: -1 });
    } catch (error) {
      // V8 reports exhausted stack space with another error class.
      if (!(error instanceof SyntaxError)) return tooComplex();
      const line = /^program\.js:(\d+)/u.exec(error.stack ?? "")?.[1];
      return failure("syntax_error", error.message + (line ? ` (line ${line})` : ""), {
        hint: "Send a function body: statements with top-level await and a final return.",
      });
    }
  }
  return null;
}

const maxNesting = 256;
/** A program that a parser cannot handle in reasonable space or time. */
export function tooComplex(): CodeActFailure {
  return failure("syntax_error", "The program is too deeply nested or too complex to parse", {
    hint: "Split it into simpler statements with intermediate variables.",
  });
}
function nestedTooDeeply(masked: string): boolean {
  let depth = 0;
  for (const [bracket] of masked.matchAll(/[()[\]{}]/gu)) {
    if (!"([{".includes(bracket)) depth--;
    else if (++depth > maxNesting) return true;
  }
  return false;
}

let broken = false;
/** After an internal crash, Node's stripper refuses every program in this thread. */
export function stripperIsBroken(): boolean {
  return broken;
}

function strip(code: string): { ok: true; source: string } | { ok: false; error: CodeActFailure } {
  const opening = "async function program() {\n";
  try {
    const stripped = stripTypeScriptTypes(`${opening}${code}\n}`, { mode: "strip" });
    return { ok: true, source: stripped.slice(opening.length, -2) };
  } catch (error) {
    const codeName = error instanceof Error && "code" in error ? error.code : undefined;
    if (
      codeName !== "ERR_INVALID_TYPESCRIPT_SYNTAX" &&
      codeName !== "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX"
    ) {
      broken = true;
      return { ok: false, error: tooComplex() };
    }
    const unsupported = codeName === "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX";
    const kind: CodeActErrorCode = unsupported ? "unsupported_syntax" : "syntax_error";
    return {
      ok: false,
      error: failure(kind, (error as Error).message, {
        hint: unsupported
          ? "Only erasable TypeScript is supported; avoid enum, namespace and parameter properties."
          : "Send a function body: statements with top-level await and a final return.",
      }),
    };
  }
}

/**
 * Strip annotations and reject predictable mistakes before starting a runner.
 * This gives fast, precise feedback. It is NOT a security boundary: the runner's
 * missing bindings and its containment are.
 *
 * It parses in the calling thread, where a hostile program can take exponential
 * time. `CodeActEngine.run` checks programs in a thread that it can replace.
 */
export function prepareProgram(program: ProgramSource, symbols: ProgramSymbols): PreparedProgram {
  const checked = checkProgram(program, symbols.root, symbols.bindings);
  return "unknown" in checked
    ? { ok: false, error: symbols.unknownSymbol(checked.unknown) }
    : checked;
}

export function checkProgram(
  program: ProgramSource,
  root: string,
  bindings: ProgramSymbols["bindings"],
): CheckedProgram {
  let source = program.code;
  if (nestedTooDeeply(maskLiterals(source))) return { ok: false, error: tooComplex() };
  if (program.language === "ts") {
    const stripped = strip(source);
    if (!stripped.ok)
      return { ok: false, error: forbidden(maskLiterals(source)) ?? stripped.error };
    source = stripped.source;
  }
  const masked = maskLiterals(source);
  const denied = forbidden(masked);
  if (denied) return { ok: false, error: denied };
  const invalid = parseFailure(source);
  if (invalid) {
    const stripped = program.language === "js" ? strip(source) : undefined;
    // Stripping alone accepts a program that closes its wrapper.
    const isTypeScript = stripped?.ok === true && parseFailure(stripped.source) === null;
    return {
      ok: false,
      error: isTypeScript
        ? { ...invalid, hint: 'This looks like TypeScript; set language to "ts".' }
        : invalid,
    };
  }
  const id = "([A-Za-z_$][\\w$]*)";
  // Not a property of another object, but possibly spread.
  const access = new RegExp(
    `(?<![\\w$]|(?<!\\.\\.)\\.)${root}\\s*\\??\\.\\s*${id}(?:\\s*\\??\\.\\s*${id})?`,
    "gu",
  );
  for (const [, namespace = "", method] of masked.matchAll(access)) {
    const methods = Object.hasOwn(bindings, namespace) ? bindings[namespace] : undefined;
    if (methods === undefined || (method !== undefined && !methods.includes(method)))
      return {
        ok: false,
        unknown: [root, namespace, ...(method === undefined ? [] : [method])].join("."),
      };
  }
  return { ok: true, source };
}
