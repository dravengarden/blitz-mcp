"""MCP stdio smoke test for the Blitz commerce demo (both protocol eras).

Usage: python3 eval/p0/mcp_smoke.py PATH/TO/blitz-commerce-demo
Needs workerd, bwrap, esbuild on PATH (nix develop) and a user systemd with
cgroup delegation. Exits 1 on any failed check.
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fixture  # noqa: E402
import tasks as task_suite  # noqa: E402

MANIFEST = HERE.parent.parent / "examples" / "commerce" / "manifest.json"
META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientInfo": {"name": "smoke", "version": "0"},
    "io.modelcontextprotocol/clientCapabilities": {},
}


class Client:
    def __init__(self, cmd):
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.n = 0

    def send(self, method, params=None, notify=False):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        if not notify:
            self.n += 1
            msg["id"] = self.n
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()
        if notify:
            return None
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("server closed")
            reply = json.loads(line)
            if reply.get("id") == self.n:
                return reply

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=30)


failures = []


def check(name, cond, detail=""):
    print(("ok   " if cond else "FAIL ") + name + (f"  {detail}" if detail and not cond else ""))
    if not cond:
        failures.append(name)


def main():
    binary = sys.argv[1]
    with tempfile.TemporaryDirectory() as tmp:
        db = str(pathlib.Path(tmp) / "fixture.sqlite")
        fixture.build(db, scale=0.05)
        import sqlite3

        truth = {t.id: t.truth(sqlite3.connect(db)) for t in task_suite.tasks(sqlite3.connect(db))}
        cmd = [binary, "--fixture", db, "--manifest", str(MANIFEST)]

        # Era 2025-11-25: initialize handshake.
        c = Client(cmd)
        init = c.send("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "0"}})
        check("2025: initialize", "result" in init, json.dumps(init)[:300])
        c.send("notifications/initialized", notify=True)
        tools = c.send("tools/list", {})
        names = [t["name"] for t in tools.get("result", {}).get("tools", [])]
        check("2025: tools/list is status, read", names == ["status", "read"], str(names))
        resident = len(json.dumps(tools["result"]["tools"], separators=(",", ":")))
        check("2025: resident surface under 4096 bytes", resident < 4096, str(resident))
        status = c.send("tools/call", {"name": "status", "arguments": {}})
        check("2025: status", status.get("result", {}).get("structuredContent", {}).get("grant", {}).get("mode") == "read", json.dumps(status)[:300])
        idx = c.send("tools/call", {"name": "read", "arguments": {"help": "index"}})
        topics = [t["topic"] for t in idx["result"]["structuredContent"]["index"]]
        check("2025: help index", "orders" in topics, str(topics))
        orders = c.send("tools/call", {"name": "read", "arguments": {"help": "orders"}})
        check("2025: help topic has declarations", "function count" in orders["result"]["structuredContent"].get("declarations", ""))
        prog = "const r = await api.orders.count({ status: 'refunded', created_from: '2026-03-01', created_to: '2026-03-31' }); return r.count;"
        got = c.send("tools/call", {"name": "read", "arguments": {"program": prog}})
        sc = got["result"].get("structuredContent", {})
        check("2025: program answers f02-a", sc.get("value") == truth["f02-a"], json.dumps(sc)[:300])
        bad = c.send("tools/call", {"name": "read", "arguments": {"program": "return await api.orders.count({ status: 'lost' });"}})
        check("2025: schema refusal is a tool error", bad["result"].get("isError") is True and bad["result"]["structuredContent"]["error"]["code"] == "invalid_argument", json.dumps(bad)[:300])
        c.close()

        # Era 2026-07-28: stateless, discovery then calls with _meta.
        c = Client(cmd)
        disc = c.send("server/discover", {"_meta": META})
        check("2026: server/discover", "result" in disc, json.dumps(disc)[:300])
        tools = c.send("tools/list", {"_meta": META})
        check("2026: tools/list", [t["name"] for t in tools.get("result", {}).get("tools", [])] == ["status", "read"], json.dumps(tools)[:300])
        prog = (
            "const out = []; let cursor; do { const p = await api.customers.find({ tier: 'enterprise', country: 'JP', limit: 500, cursor }); "
            "out.push(...p.items); cursor = p.next_cursor ?? undefined; } while (cursor); return out.length;"
        )
        got = c.send("tools/call", {"name": "read", "arguments": {"program": prog}, "_meta": META})
        sc = got.get("result", {}).get("structuredContent", {})
        check("2026: paged program answers f02-b", sc.get("value") == truth["f02-b"], json.dumps(got)[:400])
        c.close()
    print("ok" if not failures else f"{len(failures)} failure(s)")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
