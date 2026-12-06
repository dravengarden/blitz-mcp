import assert from "node:assert/strict";
import { spawn, execFile } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

const interop = fileURLToPath(new URL("../bin/interop", import.meta.url));
const run = promisify(execFile);

function check(result) {
  assert.equal(result.protocolVersion, "2026-07-28");
  assert.deepEqual(result.tools, ["app", "confirm", "echo", "overflow", "start_task"]);
  assert.deepEqual(result.echo, { text: "Sample interop message." });
  assert.equal(result.resource[0].uri, "mem://samples/notes.txt");
  assert.equal(result.resource[0].text, "Sample notes");
  assert.deepEqual(result.skills, ["skill://demo/SKILL.md"]);
}

test("executable interop HTTP fixture", { timeout: 10000 }, async (t) => {
  const child = spawn(process.execPath, [interop, "server", "--port", "0"], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const exited = once(child, "exit");
  t.after(async () => {
    if (child.exitCode === null) child.kill("SIGTERM");
    await exited;
  });
  const lines = createInterface({ input: child.stdout });
  t.after(() => lines.close());
  const line = await Promise.race([
    once(lines, "line").then(([value]) => value),
    exited.then(() => {
      throw new Error("Interop server exited before ready");
    }),
  ]);
  const address = JSON.parse(line);
  const result = await run(process.execPath, [interop, "client", address.endpoint], {
    timeout: 5000,
  });
  check(JSON.parse(result.stdout));
});

test("executable interop STDIO fixture", { timeout: 10000 }, async () => {
  const result = await run(
    process.execPath,
    [interop, "client", "--stdio", process.execPath, interop, "server", "--stdio"],
    {
      timeout: 8000,
    },
  );
  check(JSON.parse(result.stdout));
});

test(
  "interop method flags match the cross-language fixture vocabulary",
  { timeout: 10000 },
  async () => {
    const echo = await run(process.execPath, [
      interop,
      "-mode=client",
      "-transport=stdio",
      "-method=tools/call",
      "-text=hello",
    ]);
    assert.deepEqual(JSON.parse(echo.stdout).structuredContent, { text: "hello" });
    const task = await run(process.execPath, [
      interop,
      "-mode=client",
      "-transport=stdio",
      "-method=tools/call",
      "-tool=start_task",
    ]);
    assert.equal(JSON.parse(task.stdout).resultType, "task");
  },
);
