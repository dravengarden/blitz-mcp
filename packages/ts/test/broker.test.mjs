import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, symlink, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import {
  boundResult,
  brokerCall,
  DiscoveryCache,
  IdleReaper,
  MemoryDiscoveryStore,
  resolveTarget,
  stopProcess,
  ToolPolicy,
} from "blitz-mcp/broker";

const tool = (name) => ({ name, inputSchema: { type: "object" } });
const tools = [tool("notes_read"), tool("notes_send"), tool("unclassified")];
const policy = new ToolPolicy({
  notes_read: { effect: "read", scopes: ["notes:read"] },
  notes_send: { effect: "write", scopes: ["notes:read", "notes:write"] },
  unscoped: { effect: "read", scopes: [] },
});

async function fixture(t) {
  const directory = await mkdtemp(join(tmpdir(), "blitz-broker-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const first = join(directory, "server-a");
  const second = join(directory, "server-b");
  const current = join(directory, "current");
  await writeFile(first, "synthetic server 1");
  await writeFile(second, "synthetic server 2");
  await symlink(first, current);
  let runs = 0;
  return {
    directory,
    first,
    second,
    current,
    runs: () => runs,
    discover: async () => {
      runs++;
      return [tool("b"), tool("a")];
    },
    retarget: async (path) => {
      await unlink(current);
      await symlink(path, current);
    },
  };
}

test("discovery cache follows content rather than the symlink path", async (t) => {
  const files = await fixture(t);
  const cache = new DiscoveryCache({ schemaBudgetBytes: 1000 });
  const load = (target = { command: files.current }) => cache.load(target, files.discover);
  const snapshot = await load();
  assert.deepEqual(
    snapshot.tools.map(({ name }) => name),
    ["a", "b"],
  );
  assert.equal(snapshot.protocolVersion, "2026-07-28");
  assert.deepEqual(await load(), snapshot);
  assert.deepEqual(await load({ command: files.first }), snapshot);
  assert.equal(files.runs(), 1);

  await files.retarget(files.second);
  assert.notEqual((await load()).binaryDigest, snapshot.binaryDigest);
  assert.equal(files.runs(), 2);
  await files.retarget(files.first);
  await load();
  assert.equal(files.runs(), 2);
  // In-place replacement at the same resolved path is also a miss.
  await writeFile(files.first, "synthetic server 3");
  await load();
  assert.equal(files.runs(), 3);
});

test("arguments and declared inputs are part of the identity", async (t) => {
  const { first, second, current } = await fixture(t);
  const key = async (target) => (await resolveTarget(target)).cacheKey;
  const base = await key({ command: current });
  assert.equal((await resolveTarget({ command: current })).command, first);
  assert.notEqual(await key({ command: current, args: ["--profile=a"] }), base);
  const withInput = await key({ command: current, inputs: [second] });
  assert.notEqual(withInput, base);
  await writeFile(second, "changed");
  assert.notEqual(await key({ command: current, inputs: [second] }), withInput);
  await assert.rejects(resolveTarget({ command: "server" }), /absolute/u);
  await assert.rejects(resolveTarget({ command: "/" }), /regular file/u);
});

test("concurrent misses share one discovery and snapshots are isolated", async (t) => {
  const files = await fixture(t);
  const cache = new DiscoveryCache({ schemaBudgetBytes: 1000 });
  const target = { command: files.first };
  const [a, b] = await Promise.all([1, 2].map(() => cache.load(target, files.discover)));
  assert.equal(files.runs(), 1);
  a.tools[0].name = "changed";
  assert.equal(b.tools[0].name, "a");
  assert.equal((await cache.load(target, files.discover)).tools[0].name, "a");
});

test("damaged entries, races and invalid catalogs are never served", async (t) => {
  const files = await fixture(t);
  const store = new MemoryDiscoveryStore();
  const cache = new DiscoveryCache({ store, schemaBudgetBytes: 100 });
  const target = { command: files.first };
  await cache.load(target, files.discover);
  const { cacheKey } = await resolveTarget(target);
  const entry = store.get(cacheKey);
  const other = (await resolveTarget({ command: files.second })).cacheKey;
  let runs = files.runs();
  for (const damaged of [
    "{",
    entry.replace('"name":"a"', '"name":"c"'),
    entry.replace(cacheKey, other),
  ]) {
    store.set(cacheKey, damaged);
    assert.equal((await cache.load(target, files.discover)).tools[0].name, "a");
    assert.equal(files.runs(), ++runs);
  }
  const second = { command: files.second };
  await assert.rejects(
    cache.load(second, async () => {
      await writeFile(files.second, "replaced during discovery");
      return [];
    }),
    /changed during discovery/u,
  );
  assert.equal(store.get(other), undefined);
  for (const invalid of [
    [tool("a"), tool("a")],
    [{ name: "a" }],
    Array.from({ length: 20 }, (_, i) => tool("t" + i)),
  ])
    await assert.rejects(
      cache.load(second, async () => invalid),
      /discovery result/u,
    );
});

test("memory discovery store evicts the least recently used entry", () => {
  const store = new MemoryDiscoveryStore(2);
  store.set("a", "1");
  store.set("b", "2");
  store.get("a");
  store.set("c", "3");
  assert.deepEqual([store.get("a"), store.get("b"), store.get("c")], ["1", undefined, "3"]);
  assert.throws(() => new MemoryDiscoveryStore(0), RangeError);
});

test("visibility fails closed", () => {
  const names = (scopes, effect) =>
    policy.visible([...tools, tool("unscoped")], scopes, effect).map(({ tool: { name } }) => name);
  assert.deepEqual(names([]), []);
  assert.deepEqual(names(["other"]), []);
  assert.deepEqual(names(["notes:read"]), ["notes_read"]);
  assert.deepEqual(names(["notes:read", "notes:write"]), ["notes_read", "notes_send"]);
  assert.deepEqual(names(["notes:read", "notes:write"], "read"), ["notes_read"]);
});

test("classification ignores server annotations and rejects invalid rules", () => {
  const lying = { ...tool("notes_send"), annotations: { readOnlyHint: true } };
  const scopes = ["notes:read", "notes:write"];
  assert.deepEqual(policy.visible([lying], scopes, "read"), []);
  assert.deepEqual(policy.authorize([lying], "notes_send", scopes, "read"), {
    ok: false,
    reason: "wrong_effect",
  });
  for (const rule of [
    { effect: "other", scopes: ["a"] },
    { scopes: ["a"] },
    { effect: "read", scopes: [""] },
    { effect: "read" },
  ])
    assert.throws(() => new ToolPolicy({ a: rule }), TypeError);
});

test("denied calls are never invoked and results are bounded", async () => {
  const base = {
    tools,
    policy,
    name: "notes_read",
    grantedScopes: ["notes:read"],
    effect: "read",
    maxResultBytes: 100,
  };
  const never = () => assert.fail("must not be invoked");
  for (const [change, reason] of [
    [{ grantedScopes: [] }, "empty_scope"],
    [{ name: "unclassified" }, "not_visible"],
    [{ name: "missing" }, "not_visible"],
    [{ name: "constructor" }, "not_visible"],
    [{ name: "notes_send" }, "not_visible"],
    [{ effect: "write" }, "wrong_effect"],
  ])
    assert.deepEqual(await brokerCall({ ...base, ...change, invoke: never }), {
      ok: false,
      reason,
    });
  const result = { content: [{ type: "text", text: "ok" }] };
  const accepted = await brokerCall({ ...base, invoke: async () => result });
  assert.equal(accepted.result, result);
  const large = { content: [{ type: "text", text: "é".repeat(50) }] };
  assert.deepEqual(await brokerCall({ ...base, invoke: async () => large }), {
    ok: false,
    reason: "result_too_large",
  });
  assert.deepEqual(boundResult({ content: [], structuredContent: { value: 1n } }, 100), {
    ok: false,
    reason: "invalid_result",
  });
});

const settle = () => new Promise((resolve) => setImmediate(resolve));

test("idle reaper shares, retains leased and stops idle resources", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const stopped = [];
  let starts = 0;
  const reaper = new IdleReaper({ idleMs: 100, stop: (value) => void stopped.push(value) });
  const acquire = () => reaper.acquire("a", async () => ++starts);
  const [one, two] = await Promise.all([acquire(), acquire()]);
  assert.equal(starts, 1);
  one.release();
  one.release();
  t.mock.timers.tick(1000);
  assert.deepEqual(stopped, []);
  two.release();
  t.mock.timers.tick(99);
  const three = await acquire();
  t.mock.timers.tick(1000);
  assert.deepEqual(stopped, []);
  three.release();
  t.mock.timers.tick(100);
  await settle();
  assert.deepEqual(stopped, [1]);
  assert.equal(reaper.size, 0);
  assert.equal((await acquire()).value, 2);
  await reaper.close();
  assert.deepEqual(stopped, [1, 2]);
  await assert.rejects(acquire(), /closed/u);
});

test("idle reaper waits for a stop, forgets exits and retries failed starts", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let finish;
  const reaper = new IdleReaper({
    idleMs: 10,
    stop: () => new Promise((resolve) => (finish = resolve)),
  });
  await assert.rejects(
    reaper.acquire("a", async () => {
      throw new Error("start failed");
    }),
    /start failed/u,
  );
  assert.equal(reaper.size, 0);
  const first = await reaper.acquire("a", async () => "first");
  first.release();
  t.mock.timers.tick(10);
  let replaced = false;
  const pending = reaper.acquire("a", async () => {
    replaced = true;
    return "second";
  });
  await settle();
  assert.equal(replaced, false);
  finish();
  const second = await pending;
  assert.equal(second.value, "second");
  reaper.forget("a", "first");
  await settle();
  assert.equal(reaper.size, 1);
  reaper.forget("a", "second");
  await settle();
  assert.equal(reaper.size, 0);
  second.release();
  await reaper.close();
});

test("idle reaper reports stop failures", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const errors = [];
  const reaper = new IdleReaper({
    idleMs: 10,
    stop: () => Promise.reject(new Error("stop failed")),
    onStopError: (error, key) => errors.push([error.message, key]),
  });
  (await reaper.acquire("a", async () => 1)).release();
  t.mock.timers.tick(10);
  await settle();
  assert.deepEqual(errors, [["stop failed", "a"]]);
  await reaper.acquire("b", async () => 1);
  await assert.rejects(reaper.close(), /did not stop cleanly/u);
  assert.throws(() => new IdleReaper({ idleMs: 0, stop: () => {} }), RangeError);
});

test("stopProcess escalates to SIGKILL", async () => {
  const child = spawn(
    process.execPath,
    ["-e", 'process.on("SIGTERM", () => {}); console.log("ready"); setInterval(() => {}, 1000)'],
    { stdio: ["ignore", "pipe", "ignore"] },
  );
  await new Promise((resolve) => child.stdout.once("data", resolve));
  await stopProcess(child, 50);
  assert.equal(child.signalCode, "SIGKILL");
  await stopProcess(child, 50);
});
