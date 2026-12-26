import { stripTypeScriptTypes } from "node:module";
import { Script } from "node:vm";
import { failure, type CodeActErrorCode, type CodeActFailure } from "./errors.js";
import {
  forbidden,
  maskLiterals,
  nestedTooDeeply,
  tooComplex,
  unknownSymbolIn,
  type CheckedProgram,
  type PreparedProgram,
  type ProgramSource,
  type ProgramSymbols,
} from "./scan.js";
import { PROGRAM_FILENAME, wrapProgram } from "./wrap.js";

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
  return unknownSymbolIn(masked, root, bindings) ?? { ok: true, source };
}
