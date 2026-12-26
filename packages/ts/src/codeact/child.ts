/**
 * Entry of the default runner's child process; never import it. It receives one
 * start message and SDK replies on stdin, and writes one JSON message per line.
 * The parent treats everything written here as untrusted.
 */
import { createInterface } from "node:readline";
import { constants, createContext, Script } from "node:vm";
import { BOOTSTRAP, PROGRAM_FILENAME, wrapProgram } from "./wrap.js";

interface Realm {
  deliver(text: string): void;
  run(program: unknown): Promise<void>;
}
interface StartMessage {
  source: string;
  root: string;
  bindings: Record<string, string[]>;
}

const send = (text: string): void => {
  try {
    process.stdout.write(text + "\n");
  } catch {
    // A host-realm exception must not reach the program.
  }
};
// A rejected call that the program never awaited is not a result.
process.on("unhandledRejection", () => undefined);

const context = createContext(constants.DONT_CONTEXTIFY, {
  codeGeneration: { strings: false, wasm: false },
});
let realm: Realm | undefined;
createInterface({ input: process.stdin, crlfDelay: Infinity }).on("line", (line) => {
  if (realm !== undefined) {
    realm.deliver(line);
    return;
  }
  const { source, root, bindings } = JSON.parse(line) as StartMessage;
  const bootstrap = new Script(BOOTSTRAP).runInContext(context) as (
    send: (text: string) => void,
    manifest: string,
  ) => Realm;
  realm = bootstrap(send, JSON.stringify({ root, bindings }));
  let program: unknown;
  try {
    program = new Script(wrapProgram(source), {
      filename: PROGRAM_FILENAME,
      lineOffset: -1,
    }).runInContext(context);
  } catch (error) {
    // For a host whose own check does not use V8, which alone finds some errors.
    const { message, stack } = error as Error;
    const at = /^program\.js:(\d+)/u.exec(stack ?? "")?.[1];
    send(JSON.stringify({ type: "syntax_error", message: message + (at ? ` (line ${at})` : "") }));
    return;
  }
  void realm.run(program);
});
