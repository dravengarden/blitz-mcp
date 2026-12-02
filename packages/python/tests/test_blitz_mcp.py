from __future__ import annotations

import base64
import http.server
import json
import pathlib
import threading
import unittest

from blitz_mcp import (
    MCP_LATEST,
    MCP_LEGACY,
    BlitzClient,
    Channel,
    MAX_FRAME_BYTES,
    MemoryReceiptStore,
    RejectError,
    WriteError,
    digest,
    ingest,
    jcs,
    mac,
    operation_fingerprint,
    parse_operation_id,
    validate_domain,
)

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]


class TestBlitzMcpPython(unittest.TestCase):
    def test_encoding_vectors_v1(self) -> None:
        doc = json.loads((REPO_ROOT / "spec/vectors/encoding/v1.json").read_text(encoding="utf-8"))
        for vec in doc["vectors"]:
            raw = (
                base64.b64decode(vec["raw_base64"])
                if "raw_base64" in vec
                else vec["raw"].encode("utf-8")
            )
            if vec["expect"] == "accept":
                canon = ingest(raw, doc["numeric"])
                self.assertEqual(jcs(canon), vec["canonical"], vec["id"])
                self.assertEqual(digest(vec["operation"], canon), vec["digest"], vec["id"])
            else:
                with self.assertRaises(RejectError, msg=vec["id"]) as ctx:
                    ingest(raw, doc["numeric"])
                self.assertEqual(ctx.exception.code, vec["reason"], vec["id"])

    def test_frame_channel(self) -> None:
        host_secret = b"host-secret"
        sandbox_secret = b"sandbox-secret"
        ch = Channel(1, host_secret, sandbox_secret, 2)
        ok, call_id = ch.open()
        self.assertTrue(ok)
        assert isinstance(call_id, int)
        for seq in range(3):
            body = {"type": "chunk", "call": call_id, "seq": seq, "data": [seq + 1]}
            raw = json.dumps(body).encode("utf-8")
            ok, ev = ch.deliver(1, "host", body, raw, mac(host_secret, raw))
            self.assertTrue(ok)
            self.assertEqual(ev["type"], "accepted")
        end_body = {"type": "end", "call": call_id, "count": 3}
        raw = json.dumps(end_body).encode("utf-8")
        ok, ev = ch.deliver(1, "host", end_body, raw, mac(host_secret, raw))
        self.assertTrue(ok)
        self.assertEqual(ev["type"], "released")
        self.assertEqual(ev["data"], bytes([1, 2, 3]))
        ok, err = ch.deliver(1, "host", end_body, raw, mac(host_secret, raw))
        self.assertFalse(ok)
        self.assertEqual(err, "late")
        self.assertEqual(ch.recorded, 1)
        ok, err = ch.deliver(1, "host", end_body, raw, mac(sandbox_secret, raw))
        self.assertFalse(ok)
        self.assertEqual(err, "bad_auth")
        self.assertEqual(Channel.check_length(MAX_FRAME_BYTES + 1), (False, "oversize"))

    def test_writes_and_receipts(self) -> None:
        self.assertEqual(parse_operation_id("op:2026-12-02_01.a"), "op:2026-12-02_01.a")
        with self.assertRaises(WriteError):
            parse_operation_id("")
        self.assertEqual(validate_domain("orders"), "orders")
        with self.assertRaises(WriteError):
            validate_domain("Orders")

        fp1 = operation_fingerprint("sess-1", "orders", "action", "orders.cancel", '{"id":"1"}')
        fp2 = operation_fingerprint("sess-1", "orders", "action", "orders.cancel", '{"id":"2"}')
        self.assertTrue(fp1.startswith("sha256:") and len(fp1) == 71)
        self.assertNotEqual(fp1, fp2)

        store = MemoryReceiptStore()
        self.assertEqual(store.get("sess-1", "orders", "op-1").status, "unknown")
        self.assertEqual(store.claim("sess-1", "orders", "op-1", fp1)[0], "claimed")
        self.assertEqual(store.claim("sess-1", "orders", "op-1", fp1)[0], "in_flight")
        with self.assertRaises(WriteError) as ctx:
            store.claim("sess-1", "orders", "op-1", fp2)
        self.assertEqual(ctx.exception.code, "operation_conflict")
        store.commit("sess-1", "orders", "op-1", {"cancelled": True})
        kind, rec = store.claim("sess-1", "orders", "op-1", fp1)
        self.assertEqual(kind, "already_committed")
        assert rec is not None
        self.assertEqual(rec.value, {"cancelled": True})

    def test_client_http(self) -> None:
        seen = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                msg = json.loads(self.rfile.read(length).decode("utf-8"))
                seen.append(({k.lower(): v for k, v in self.headers.items()}, msg))
                reply = {
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": {
                        "isError": False,
                        "structuredContent": {"tool": msg["params"]["name"]},
                    },
                }
                raw = json.dumps(reply).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, format: str, *args: object) -> None:
                pass

        srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            client = BlitzClient(
                f"http://127.0.0.1:{port}/mcp/blitz",
                headers={"Authorization": "Bearer test"},
            )
            res = client.status()
            self.assertFalse(res.is_error)
            self.assertEqual(res.structured_content, {"tool": "status"})
            hdrs, _ = seen[0]
            self.assertEqual(hdrs.get("mcp-protocol-version"), MCP_LATEST)
            self.assertEqual(hdrs.get("mcp-method"), "tools/call")
            self.assertEqual(hdrs.get("mcp-name"), "status")
        finally:
            srv.shutdown()
            srv.server_close()

    def test_client_exact_tools_execute_schema_and_non_object_across_eras(self) -> None:
        seen = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                msg = json.loads(self.rfile.read(length).decode("utf-8"))
                seen.append(({k.lower(): v for k, v in self.headers.items()}, msg))
                tool = msg["params"]["name"]
                if tool == "items_list":
                    result: dict[str, object] = {
                        "isError": False,
                        "content": [{"type": "text", "text": '["a","b"]'}],
                    }
                else:
                    result = {
                        "isError": False,
                        "structuredContent": {
                            "outcome": "done",
                            "tool": tool,
                            "args": msg["params"]["arguments"],
                        },
                    }
                raw = json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, format: str, *args: object) -> None:
                pass

        srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            for ver in (MCP_LATEST, MCP_LEGACY):
                c = BlitzClient(
                    f"http://127.0.0.1:{port}/mcp/blitz",
                    protocol_version=ver,
                    tool_prefix="kv_",
                )
                direct = c.call_exact_tool("items_list", {"limit": 2})
                self.assertEqual(direct.structured_content, ["a", "b"])
                ea = c.execute_action(action="items.write", arguments={"key": "k"}, operation="op-1")
                self.assertEqual(ea.structured_content["tool"], "kv_execute")
                self.assertNotIn("domain", ea.structured_content["args"])
                ep = c.execute_program(program="return 1;", operation="op-2")
                self.assertEqual(ep.structured_content["tool"], "kv_execute")
                self.assertNotIn("domain", ep.structured_content["args"])
            self.assertEqual(seen[0][1]["params"]["name"], "items_list")
            self.assertEqual(seen[0][0].get("mcp-protocol-version"), MCP_LATEST)
            self.assertEqual(seen[3][0].get("mcp-protocol-version"), MCP_LEGACY)
            self.assertIsNone(seen[3][0].get("mcp-method"))
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
