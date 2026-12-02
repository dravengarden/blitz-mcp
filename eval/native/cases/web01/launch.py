"""Expose official Playwright tools with the same trial policy in both arms."""

import errno
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
from threading import Lock, Thread

from app import ORIGIN, start

TOOLS = {"browser_navigate", "browser_snapshot", "browser_click"}
SNAPSHOT = re.compile(r"- \[Snapshot\]\(out/(page-[0-9TZ.\-]+\.yml)\)")
NAVIGATION = re.compile(re.escape(ORIGIN) + r"/(?:queue\?page=[123]|exception/EX-\d{3})")


def allowed(params):
    tool = params.get("name")
    args = params.get("arguments") or {}
    if tool == "browser_navigate":
        return set(args) == {"url"} and bool(NAVIGATION.fullmatch(str(args["url"])))
    if tool == "browser_snapshot":
        return not args
    if tool == "browser_click":
        return set(args) <= {"ref", "target", "element"} and bool(args.get("ref") or args.get("target"))
    return False


def main():
    node, chrome = sys.argv[1:]
    with socket.socket() as probe:
        probe.settimeout(1)
        try:
            probe.connect(("192.0.2.1", 443))
        except OSError as exc:
            if exc.errno != errno.ENETUNREACH:
                raise
        else:
            raise RuntimeError("network namespace permits non-loopback traffic")
    app = start(Path("/trial"))
    Thread(target=app.serve_forever, daemon=True).start()
    argv = [
        node, "/bench/node_modules/@playwright/mcp/cli.js", "--browser", "chromium",
        "--executable-path", chrome, "--headless", "--isolated", "--no-sandbox",
        "--allowed-origins", ORIGIN, "--image-responses", "omit", "--output-dir", "/trial/out",
        "--timeout-action", "3000", "--timeout-navigation", "3000", "--no-webmcp",
    ]
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        lock = Lock()

        def emit(msg):
            with lock:
                print(json.dumps(msg), flush=True)

        def responses():
            for line in child.stdout:
                msg = json.loads(line)
                if isinstance(msg.get("result"), dict) and "tools" in msg["result"]:
                    msg["result"]["tools"] = [
                        tool for tool in msg["result"]["tools"] if tool["name"] in TOOLS
                    ]
                for block in (msg.get("result") or {}).get("content", []):
                    if block.get("type") == "text":
                        block["text"] = SNAPSHOT.sub(
                            lambda match: (Path("/trial/out") / match[1]).read_text().rstrip(), block["text"]
                        )
                emit(msg)

        reader = Thread(target=responses, daemon=True)
        reader.start()
        try:
            for line in sys.stdin:
                msg = json.loads(line)
                if msg.get("method") == "tools/call" and not allowed(msg.get("params") or {}):
                    with open("/trial/blocked", "a") as output:
                        output.write("blocked\n")
                    emit({"jsonrpc": "2.0", "id": msg["id"], "result": {
                        "isError": True, "content": [{"type": "text", "text": "Outside benchmark scope"}],
                    }})
                    continue
                child.stdin.write(line)
                child.stdin.flush()
        finally:
            child.stdin.close()
            child.wait(timeout=5)
            reader.join(timeout=5)
            app.shutdown()


if __name__ == "__main__":
    main()
