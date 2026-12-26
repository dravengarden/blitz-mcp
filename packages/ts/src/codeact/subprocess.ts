import { spawn, type ChildProcess, type ChildProcessByStdio } from "node:child_process";
import type { Readable, Writable } from "node:stream";
import { dirname, parse } from "node:path";
import { fileURLToPath } from "node:url";
import { z } from "zod";
import { failure, type CodeActFailure } from "./errors.js";
import { parseJson } from "./json.js";
import type { CodeActRunner, RunnerRequest, RunnerResult } from "./runner.js";
import type { JsonValue } from "../types.js";

export interface RunnerCommand {
  readonly command: string;
  readonly args: readonly string[];
  /** Directory holding the runner's own code; the only project path it must read. */
  readonly codeDirectory: string;
}
export interface WrappedCommand extends Pick<RunnerCommand, "command" | "args"> {
  /** Bytes the wrapper reads from file descriptor 3 until its end. */
  readonly input?: Uint8Array;
  /** Called once after the process has exited; the result waits for it. */
  readonly release?: () => Promise<void>;
}
export interface SubprocessRunnerOptions {
  /** Node 24+ executable. Default: the current process's executable. */
  readonly nodePath?: string;
  /** V8 old-space limit. This is not a limit on total process memory. */
  readonly maxHeapMiB?: number;
  /**
   * Run the same child under an external sandbox such as bwrap. The wrapper
   * must forward stdin/stdout and terminate its child when it is killed.
   */
  readonly wrap?: (command: RunnerCommand) => WrappedCommand;
}

const id = z.number().int().positive();
const childMessage = z.discriminatedUnion("type", [
  z.object({ type: z.literal("call"), id, symbol: z.string(), args: z.unknown() }),
  z.object({ type: z.literal("done"), value: z.unknown() }),
  z.object({ type: z.literal("failed_call"), id }),
  z.object({ type: z.enum(["error", "syntax_error"]), message: z.string() }),
]);
const FRAME_OVERHEAD = 64 * 1024;

function kill(child: ChildProcess): void {
  try {
    // The child leads its own process group, so a wrapper's children go too.
    if (child.pid !== undefined && process.platform !== "win32")
      process.kill(-child.pid, "SIGKILL");
    else child.kill("SIGKILL");
  } catch {
    child.kill("SIGKILL");
  }
}

/**
 * Default runner: one fresh Node process per program, with an empty environment,
 * no file, process, worker or addon permission, no string code generation and a
 * separate realm that contains only ECMAScript built-ins and the SDK.
 *
 * Node does not claim to contain hostile code, and its permission model does not
 * cover the network here. Use `wrap` or another `CodeActRunner` for untrusted programs.
 */
export class SubprocessRunner implements CodeActRunner {
  readonly #options: SubprocessRunnerOptions;
  constructor(options: SubprocessRunnerOptions = {}) {
    const heap = options.maxHeapMiB ?? 128;
    if (!Number.isSafeInteger(heap) || heap < 16) throw new RangeError("Invalid heap limit");
    this.#options = options;
  }

  #command(): WrappedCommand {
    const entry = fileURLToPath(new URL("./child.js", import.meta.url));
    const codeDirectory = dirname(entry);
    const command = {
      command: this.#options.nodePath ?? process.execPath,
      args: [
        "--permission",
        `--allow-fs-read=${codeDirectory}`,
        "--disallow-code-generation-from-strings",
        "--no-warnings",
        `--max-old-space-size=${this.#options.maxHeapMiB ?? 128}`,
        entry,
      ],
      codeDirectory,
    };
    return this.#options.wrap?.(command) ?? command;
  }

  async run(request: RunnerRequest): Promise<RunnerResult> {
    if (request.signal.aborted) return { ok: false, reason: "crashed" };
    const { command, args, input, release } = this.#command();
    return new Promise((resolve) => {
      const child = spawn(command, args, {
        cwd: parse(process.execPath).root,
        env: {},
        stdio: ["pipe", "pipe", "ignore", input === undefined ? "ignore" : "pipe"],
        detached: process.platform !== "win32",
        windowsHide: true,
      }) as ChildProcessByStdio<Writable, Readable, null>;
      const exited = new Promise<void>((done) => {
        child.once("close", done);
        // A process that could not start does not close.
        child.once("error", () => child.pid === undefined && done());
      });
      const failures = new Map<number, CodeActFailure>();
      const seen = new Set<number>();
      let settled = false;
      const finish = (result: RunnerResult): void => {
        if (settled) return;
        settled = true;
        request.signal.removeEventListener("abort", abort);
        kill(child);
        for (const stream of child.stdio) stream?.destroy();
        // Hold the result, and so the slot, until the process is gone.
        void exited.then(release).then(
          () => resolve(result),
          () => resolve(result),
        );
      };
      const abort = (): void => finish({ ok: false, reason: "crashed" });
      const write = (message: unknown): void => {
        if (!settled) child.stdin.write(JSON.stringify(message) + "\n");
      };
      const call = async (callId: number, symbol: string, input: unknown): Promise<void> => {
        const result = await request.invoke(symbol, input);
        if (!result.ok) failures.set(callId, result.error);
        write({ type: "result", id: callId, ...result });
      };
      const receive = (line: string): void => {
        let json: JsonValue;
        try {
          json = parseJson(line);
        } catch {
          return abort();
        }
        const parsed = childMessage.safeParse(json);
        if (!parsed.success) return abort();
        const message = parsed.data;
        switch (message.type) {
          case "call":
            if (seen.has(message.id)) return abort();
            seen.add(message.id);
            call(message.id, message.symbol, message.args).catch(abort);
            return;
          case "done":
            return finish({ ok: true, value: (message.value ?? null) as JsonValue });
          case "failed_call":
            return finish({
              ok: false,
              reason: "sdk_error",
              error: failures.get(message.id) ?? failure("handler_error", "An SDK call failed"),
            });
          case "error":
            return finish({ ok: false, reason: "runtime_error", message: message.message });
          case "syntax_error":
            return finish({ ok: false, reason: "syntax_error", message: message.message });
        }
      };

      request.signal.addEventListener("abort", abort, { once: true });
      child.once("error", abort);
      child.once("close", abort);
      for (const stream of child.stdio) stream?.on("error", () => undefined);
      if (input !== undefined) (child.stdio[3] as Writable).end(input);
      const limit = request.maxResultBytes + FRAME_OVERHEAD;
      let chunks: Buffer[] = [];
      let buffered = 0;
      child.stdout.on("data", (chunk: Buffer) => {
        let start = 0;
        while (!settled) {
          const newline = chunk.indexOf(10, start);
          const part = chunk.subarray(start, newline < 0 ? undefined : newline);
          buffered += part.byteLength;
          if (buffered > limit) return finish({ ok: false, reason: "result_too_large" });
          chunks.push(part);
          if (newline < 0) return;
          const line = Buffer.concat(chunks, buffered).toString("utf8");
          chunks = [];
          buffered = 0;
          start = newline + 1;
          receive(line);
        }
      });
      write({
        type: "start",
        source: request.source,
        root: request.root,
        bindings: request.bindings,
      });
    });
  }
}
