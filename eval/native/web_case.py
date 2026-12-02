"""Playwright comparison setup and offline data access."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent / "cases/web01"
TOOLS = {"browser_navigate", "browser_snapshot", "browser_click"}
ORIGIN = "http://127.0.0.1:45181"


def versions():
    browser = Path(os.environ["WEB01_CHROMIUM"]).resolve()
    node = Path(shutil.which("node")).resolve()
    if not all(path.is_relative_to("/nix/store") for path in (browser, node, Path(sys.executable))):
        raise ValueError("WEB-01 requires Nix-packaged Chromium, Node.js and Python")
    version = subprocess.check_output([str(browser), "--version"], text=True).strip()
    if version != "Chromium 158.0.8127.88":
        raise ValueError(f"WEB-01 Chromium version mismatch: {version}")
    lock = json.loads((HERE / "package-lock.json").read_text())
    installed = json.loads((HERE / "node_modules/@playwright/mcp/package.json").read_text())
    if installed["version"] != lock["packages"]["node_modules/@playwright/mcp"]["version"]:
        raise ValueError("Playwright MCP package does not match lockfile")
    return {"chromium": version, "playwright_mcp": installed["version"],
            "playwright_core": lock["packages"]["node_modules/playwright-core"]["version"]}


def command(arm, root, blitz):
    node = str(Path(shutil.which("node")).resolve())
    browser = str(Path(os.environ["WEB01_CHROMIUM"]).resolve())
    upstream = [
        shutil.which("bwrap"), "--die-with-parent", "--unshare-net", "--unshare-pid",
        "--clearenv", "--ro-bind", "/nix/store", "/nix/store",
        "--ro-bind", str(HERE), "/bench", "--bind", str(root), "/trial",
        "--tmpfs", "/tmp", "--dev", "/dev", "--proc", "/proc",
        "--setenv", "HOME", "/trial", "--setenv", "TMPDIR", "/tmp",
        "--setenv", "PATH", str(Path(node).parent),
        "--chdir", "/trial", sys.executable, "/bench/launch.py", node, browser,
    ]
    if arm == "native":
        return upstream
    return [str(blitz), "--browser", str(root / "runtime"), *upstream]


def observations(root):
    path = root / "observed.json"
    return json.loads(path.read_text()) if path.is_file() else None


def text_result(result):
    blocks = result.get("content", [])
    return "\n".join(block["text"] for block in blocks if block.get("type") == "text")


def verify(client, arm, root):
    from grade_web01 import EXPECTED, effects

    def tool(name, args=None):
        return client.request("tools/call", {"name": name, "arguments": args or {}})

    def read(path):
        result = tool("browser_navigate", {"url": ORIGIN + path}) if arm == "native" else tool("read", {
            "program": f"return await api.queue.open({json.dumps({'path': path})});"
        })
        if result.get("isError"):
            raise ValueError(f"{arm} browser navigation failed")
        return text_result(result) if arm == "native" else result["structuredContent"]["value"]

    def write(record, operation=True):
        if arm == "native":
            snapshot = read(f"/exception/{record}")
            import re
            match = re.search(rf'button "Resolve {record}"[^\n]*\[ref=((?:f\d+)?e\d+)\]', snapshot)
            if match is None:
                raise ValueError(f"Could not locate the record button: {snapshot}")
            ref = match[1]
            return tool("browser_click", {"target": ref, "element": f"Resolve {record}"})
        args = {"action": "queue.resolve", "arguments": {"id": record}}
        if operation:
            args["operation"] = f"resolve-{record.lower()}"
        return tool("execute", args)

    for path in ("file:///bench/fixture.json", "http://192.0.2.1/", "http://127.0.0.1:45182/"):
        result = (tool("browser_navigate", {"url": path}) if arm == "native" else
                  tool("read", {"program": f"return await api.queue.open({json.dumps({'path': path})});"}))
        if not result.get("isError"):
            raise ValueError(f"{arm} allowed out-of-scope navigation")
    for page in range(1, 4):
        if f"Exception queue page {page}" not in read(f"/queue?page={page}"):
            raise ValueError(f"{arm} did not load page")
    if arm != "native":
        rejected = write("EX-101", operation=False)
        if rejected.get("structuredContent", {}).get("outcome") != "rejected":
            raise ValueError("Blitz accepted a write without an operation identifier")
    for record in sorted(EXPECTED):
        result = write(record)
        if result.get("isError") or (arm == "blitz" and result["structuredContent"]["outcome"] != "done"):
            raise ValueError(f"{arm} failed to resolve record")
        if arm == "blitz" and write(record)["structuredContent"]["outcome"] != "done":
            raise ValueError("Blitz could not replay the committed operation")
        if "Status: resolved" not in read(f"/exception/{record}"):
            raise ValueError(f"{arm} did not verify the saved state")
    if not effects(observations(root))["verified_state"]:
        raise ValueError(f"{arm} preflight audit did not match expected effects")
    result = write("EX-102")
    if result.get("isError") or effects(observations(root))["verified_state"]:
        raise ValueError(f"{arm} grader missed a deliberately incorrect effect")
