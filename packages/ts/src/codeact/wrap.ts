/** Dependency-free: also loaded by the permission-restricted child process. */
export const PROGRAM_FILENAME = "program.js";

/**
 * A script whose completion value is the zero-argument async program. Compile
 * with `lineOffset: -1` to keep the author's line numbers in messages.
 */
export function wrapProgram(source: string): string {
  return `(async () => {"use strict";\n${source}\n})`;
}
