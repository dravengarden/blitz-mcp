import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import http from "node:http";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import {
  ingest,
  jcs,
  digest,
  RejectError,
  Channel,
  mac,
  MAX_FRAME_BYTES,
  parseOperationId,
  validateDomain,
  operationFingerprint,
  MemoryReceiptStore,
  WriteError,
  BlitzClient,
  MCP_LATEST,
  MCP_LEGACY,
} from "../src/index.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../..");

test("encoding vectors v1: every accept and reject vector matches blitz-core", () => {
  const doc = JSON.parse(
    readFileSync(resolve(REPO_ROOT, "spec/vectors/encoding/v1.json"), "utf8"),
  );
  for (const vec of doc.vectors) {
    const raw = vec.raw_base64
      ? Buffer.from(vec.raw_base64, "base64")
      : Buffer.from(vec.raw, "utf8");
    if (vec.expect === "accept") {
      const canon = ingest(raw, doc.numeric);
      assert.equal(jcs(canon), vec.canonical, `canonical mismatch on ${vec.id}`);
      assert.equal(
        digest(vec.operation, canon),
        vec.digest,
        `digest mismatch on ${vec.id}`,
      );
    } else {
      assert.throws(
        () => ingest(raw, doc.numeric),
        (err) => {
          assert.ok(err instanceof RejectError, `expected RejectError on ${vec.id}`);
          assert.equal(err.code, vec.reason, `reason mismatch on ${vec.id}`);
          return true;
        },
      );
    }
  }
});

test("frame vectors v1: auth, chunking, single terminal, and late recording", () => {
  const secrets = {
    host: Buffer.from("host-secret"),
    sandbox: Buffer.from("sandbox-secret"),
  };
  const sign = (role, body) => {
    const raw = Buffer.from(JSON.stringify(body), "utf8");
    return { raw, tag: mac(secrets[role], raw) };
  };

  // ok: 3 contiguous chunks + terminal
  const ch = new Channel(1, secrets, 2);
  const { call } = ch.open();
  for (let seq = 0; seq < 3; seq++) {
    const body = { type: "chunk", call, seq, data: Buffer.from([seq + 1]) };
    const { raw, tag } = sign("host", body);
    const r = ch.deliver({ generation: 1, role: "host", body }, raw, tag);
    assert.equal(r.ok, true);
  }
  {
    const body = { type: "end", call, count: 3 };
    const { raw, tag } = sign("host", body);
    const r = ch.deliver({ generation: 1, role: "host", body }, raw, tag);
    assert.equal(r.ok, true);
    assert.equal(r.event.type, "released");
    assert.deepEqual([...r.event.data], [1, 2, 3]);
  }
  // double terminal rejected and recorded
  {
    const body = { type: "end", call, count: 3 };
    const { raw, tag } = sign("host", body);
    const r = ch.deliver({ generation: 1, role: "host", body }, raw, tag);
    assert.deepEqual(r, { ok: false, refusal: "late" });
    assert.equal(ch.recorded, 1);
  }
  // wrong-direction secret
  {
    const body = { type: "end", call: 99, count: 0 };
    const raw = Buffer.from(JSON.stringify(body), "utf8");
    const badTag = mac(secrets.sandbox, raw);
    const r = ch.deliver({ generation: 1, role: "host", body }, raw, badTag);
    assert.deepEqual(r, { ok: false, refusal: "bad_auth" });
  }
  // oversize length rejected before allocation
  assert.deepEqual(Channel.checkLength(MAX_FRAME_BYTES + 1), {
    ok: false,
    refusal: "oversize",
  });
});

test("writes: OperationId, domain, fingerprint, and MemoryReceiptStore idempotency", () => {
  assert.equal(parseOperationId("op:2026-12-02_01.a"), "op:2026-12-02_01.a");
  assert.throws(() => parseOperationId(""), WriteError);
  assert.throws(() => parseOperationId("bad space"), WriteError);
  assert.equal(validateDomain("orders"), "orders");
  assert.throws(() => validateDomain("Orders"), WriteError);

  const fp1 = operationFingerprint("sess-1", "orders", "action", "orders.cancel", '{"id":"1"}');
  const fp2 = operationFingerprint("sess-1", "orders", "action", "orders.cancel", '{"id":"2"}');
  assert.match(fp1, /^sha256:[a-f0-9]{64}$/);
  assert.notEqual(fp1, fp2);

  const store = new MemoryReceiptStore();
  assert.equal(store.get("sess-1", "orders", "op-1").status, "unknown");
  assert.deepEqual(store.claim("sess-1", "orders", "op-1", fp1), { kind: "claimed" });
  assert.equal(store.claim("sess-1", "orders", "op-1", fp1).kind, "in_flight");
  assert.throws(() => store.claim("sess-1", "orders", "op-1", fp2), (e) => e.code === "operation_conflict");
  store.commit("sess-1", "orders", "op-1", { cancelled: true });
  const replay = store.claim("sess-1", "orders", "op-1", fp1);
  assert.equal(replay.kind, "already_committed");
  assert.deepEqual(replay.record.value, { cancelled: true });
});

test("BlitzClient sends MCP 2026-07-28 headers and parses structuredContent", async () => {
  const seen = [];
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      const msg = JSON.parse(body);
      seen.push({ headers: req.headers, msg });
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: msg.id,
          result: {
            isError: false,
            structuredContent: { ok: true, method: msg.method, tool: msg.params?.name },
            content: [{ type: "text", text: '{"ok":true}' }],
          },
        }),
      );
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address();
    const client = new BlitzClient({
      endpoint: `http://127.0.0.1:${port}/mcp/blitz`,
      headers: { Authorization: "Bearer test-token" },
    });
    const st = await client.status();
    assert.equal(st.isError, false);
    assert.equal(st.structuredContent.tool, "status");
    assert.equal(seen[0].headers["mcp-protocol-version"], MCP_LATEST);
    assert.equal(seen[0].headers["mcp-method"], "tools/call");
    assert.equal(seen[0].headers["mcp-name"], "status");
  } finally {
    server.close();
  }
});

test("BlitzClient exact direct tools, execute wire schema, and non-object replies across eras", async () => {
  const seen = [];
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      const msg = JSON.parse(body);
      seen.push({ headers: req.headers, msg });
      const tool = msg.params?.name;
      res.writeHead(200, { "Content-Type": "application/json" });
      if (tool === "items_list") {
        // Bare array result: structuredContent omitted per MCP 2025-11-25.
        res.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: msg.id,
            result: {
              isError: false,
              content: [{ type: "text", text: '["a","b"]' }],
            },
          }),
        );
      } else {
        res.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: msg.id,
            result: {
              isError: false,
              structuredContent: { outcome: "done", tool, args: msg.params?.arguments },
            },
          }),
        );
      }
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address();
    for (const version of [MCP_LATEST, MCP_LEGACY]) {
      const client = new BlitzClient({
        endpoint: `http://127.0.0.1:${port}/mcp/blitz`,
        protocolVersion: version,
        toolPrefix: "kv_",
      });
      const direct = await client.callExactTool("items_list", { limit: 2 });
      assert.deepEqual(direct.structuredContent, ["a", "b"]);
      const execAct = await client.executeAction({
        action: "items.write",
        arguments: { key: "k" },
        operation: "op-1",
      });
      assert.equal(execAct.structuredContent.tool, "kv_execute");
      assert.equal("domain" in execAct.structuredContent.args, false);
      const execProg = await client.executeProgram({
        program: "return 1;",
        operation: "op-2",
      });
      assert.equal(execProg.structuredContent.tool, "kv_execute");
      assert.equal("domain" in execProg.structuredContent.args, false);
    }
    assert.equal(seen[0].msg.params.name, "items_list");
    assert.equal(seen[0].headers["mcp-protocol-version"], MCP_LATEST);
    assert.equal(seen[3].headers["mcp-protocol-version"], MCP_LEGACY);
    assert.equal(seen[3].headers["mcp-method"], undefined);
  } finally {
    server.close();
  }
});
