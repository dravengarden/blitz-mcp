/** Entry of the checker thread; never import it. */
import { parentPort } from "node:worker_threads";
import type { Answer, CheckRequest } from "./checker.js";
import { checkProgram, stripperIsBroken } from "./program.js";

parentPort?.on("message", ({ root, bindings, ...program }: CheckRequest) => {
  const result = checkProgram(program, root, bindings);
  parentPort?.postMessage({ result, broken: stripperIsBroken() } satisfies Answer);
});
