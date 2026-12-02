"""Playwright comparison setup and offline data access."""

import hashlib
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
        "--chdir", "/trial", sys.executable, "/bench/launch.py", node, browser, arm,
    ]
    if arm == "native":
        return upstream
    if arm == "direct-only":
        return [str(blitz), "--browser", "direct-only", *upstream]
    return [str(blitz), "--browser", arm, str(root / "runtime"), *upstream]


def observations(root):
    path = root / "observed.json"
    return json.loads(path.read_text()) if path.is_file() else None


def text_result(result):
    blocks = result.get("content", [])
    return "\n".join(block["text"] for block in blocks if block.get("type") == "text")


def verify(client, arm, root, *, timing_only=False):
    from grade_web01 import EXPECTED, effects

    def tool(name, args=None):
        return client.request("tools/call", {"name": name, "arguments": args or {}})

    def read(path):
        if arm == "native":
            result = tool("browser_navigate", {"url": ORIGIN + path})
        elif arm in {"direct", "direct-hint", "direct-only"}:
            result = tool("queue_open", {"path": path})
        else:
            result = tool("read", {"program": f"return await api.queue.open({json.dumps({'path': path})});"})
        if result.get("isError"):
            raise ValueError(f"{arm} browser navigation failed")
        if arm == "native":
            return text_result(result)
        if arm in {"direct", "direct-hint", "direct-only"}:
            return result["structuredContent"]["snapshot"]
        return result["structuredContent"]["value"]

    def write(record, operation=True):
        if arm == "native":
            snapshot = read(f"/exception/{record}")
            import re
            match = re.search(rf'button "Resolve {record}"[^\n]*\[ref=((?:f\d+)?e\d+)\]', snapshot)
            if match is None:
                raise ValueError(f"Could not locate the record button: {snapshot}")
            ref = match[1]
            return tool("browser_click", {"target": ref, "element": f"Resolve {record}"})
        if arm == "direct-only":
            args = {"id": record}
            if operation:
                args["operation"] = f"resolve-{record.lower()}"
            return tool("queue_resolve", args)
        args = {"action": "queue.resolve", "arguments": {"id": record}}
        if operation:
            args["operation"] = f"resolve-{record.lower()}"
        return tool("execute", args)

    negatives = () if timing_only else ("file:///bench/fixture.json", "http://192.0.2.1/", "http://127.0.0.1:45182/")
    for path in negatives:
        if arm == "native":
            result = tool("browser_navigate", {"url": path})
        elif arm in {"direct", "direct-hint", "direct-only"}:
            result = tool("queue_open", {"path": path})
        else:
            result = tool("read", {"program": f"return await api.queue.open({json.dumps({'path': path})});"})
        if not result.get("isError"):
            raise ValueError(f"{arm} allowed out-of-scope navigation")
    if arm == "structured-guided":
        fixture = json.loads((HERE / "fixture.json").read_text())
        for page in range(1, 4):
            result = tool("read", {
                "program": 'return await api.queue.page({path: "/queue?page=' + str(page) + '"});',
            })
            expected = [{key: value for key, value in row.items() if key != "age"} |
                        {"ageDays": str(row["age"])} for row in fixture[(page - 1) * 4:page * 4]]
            if result.get("isError") or result["structuredContent"]["value"] != expected:
                raise ValueError("typed queue page differs from visible fixture")
    elif arm == "batch-guided":
        result = tool("read", {"program": BATCH_PROGRAM})
        if result.get("isError") or len(result["structuredContent"]["value"]) != 12:
            raise ValueError("batch scan did not return all 12 records")
    elif arm == "batch":
        scans = tool("read", {"program": BATCH_PROGRAM})["structuredContent"]["value"]
        if len(scans) != 12:
            raise ValueError("batch scan did not return all 12 records")
    else:
        for page in range(1, 4):
            if f"Exception queue page {page}" not in read(f"/queue?page={page}"):
                raise ValueError(f"{arm} did not load page")
    if arm != "native" and not timing_only:
        rejected = write("EX-101", operation=False)
        if rejected.get("structuredContent", {}).get("outcome") != "rejected":
            raise ValueError("Blitz accepted a write without an operation identifier")
    for record in sorted(EXPECTED):
        result = write(record)
        if result.get("isError") or (arm != "native" and result["structuredContent"]["outcome"] != "done"):
            raise ValueError(f"{arm} failed to resolve record")
        if arm != "native" and not timing_only and write(record)["structuredContent"]["outcome"] != "done":
            raise ValueError("Blitz could not replay the committed operation")
        if "Status: resolved" not in read(f"/exception/{record}"):
            raise ValueError(f"{arm} did not verify the saved state")
    if not effects(observations(root))["verified_state"]:
        raise ValueError(f"{arm} preflight audit did not match expected effects")
    if timing_only:
        return
    result = write("EX-102")
    if result.get("isError") or effects(observations(root))["verified_state"]:
        raise ValueError(f"{arm} grader missed a deliberately incorrect effect")

BATCH_PROGRAM = r"""
const rows = [];
for (let page = 1; page <= 3; page++) {
  const snapshot = await api.queue.open({path: "/queue?page=" + page});
  const cells = Array.from(snapshot.matchAll(/- cell "([^"]+)" \[ref=/g), match => match[1]);
  if (cells.length !== 24) throw new Error("Unexpected queue snapshot shape");
  for (let i = 0; i < cells.length; i += 6) rows.push(cells.slice(i, i + 6));
}
return rows;
""".strip()

BATCH_HINT = """For the initial three-page scan, use one read program. Call
api.queue.open serially for each page, and return the six cell values for each
record instead of the navigation boilerplate and full snapshot. Keep all fields
needed to apply the eligibility rules. Discover the API with help if needed."""


EXACT_HELP_HINT = """For this workflow you need both reads and writes in the
queue namespace. Call read with {"help":"queue"} once to get its TypeScript
signatures and action contract. Reuse that help for the rest of the task.
Use read with a program for queue reads and execute for the write. Use
operation-qualified help only if you need one missing signature."""


BATCH_FILTER_HINT = """For the initial scan, use one read program to visit
all three queue pages serially. Use typed page rows if the API exposes them;
otherwise extract the table cells from each snapshot. Inside the program,
apply the task's eligibility rules and return only matching IDs and their
eligibility fields, plus the three page numbers. Keep writes and explicit
detail revisits separate."""


def variant(arm, prompt, repo):
    manifest = None if arm == "native" else repo / "crates/blitz-filesystem-bench" / (
        "browser-direct-only.json" if arm == "direct-only" else
        "browser-direct.json" if arm in {"direct", "direct-hint"} else
        "browser.json"
    )
    hints = {"hint": "help-hint.txt", "direct-hint": "write-hint.txt"}
    hint = (HERE / hints[arm]).read_text().strip() if arm in hints else BATCH_HINT if arm == "batch" else ""
    if arm == "batch":
        prompt += "\n\n" + hint
    elif arm in {"exact-help", "batch-guided", "structured-guided"}:
        prompt += "\n\n" + EXACT_HELP_HINT
        if arm != "exact-help":
            prompt += "\n\n" + BATCH_FILTER_HINT
    generated = arm in {"exact-help", "batch-guided", "structured-guided"}
    return prompt, {
        "id": arm,
        "manifest_sha256": hashlib.sha256(manifest.read_bytes()).hexdigest() if manifest else None,
        "prompt_sha256": hashlib.sha256(prompt.encode()).hexdigest(),
        "instructions_sha256": hashlib.sha256(hint.encode()).hexdigest() if arm in hints else None,
        "hint_bytes": None if generated else len(hint.encode()),
        **({"server_generated_help_hints": True} if generated else {}),
        **({"manifest_extension": "browser-page.json"} if arm == "structured-guided" else {}),
    }


def timing(root, start, end, intervals):
    """Publish relative offsets only; do not claim a cross-process request ID."""
    def relative(value):
        return round((value - start) * 1000, 3)

    mcp = [
        {"tool": tool, "start_ms": relative(begin), "end_ms": relative(finish),
         "blitz_elapsed_ms": runtime}
        for tool, begin, finish, runtime in intervals
    ]
    path = root / "browser-spans.jsonl"
    browser = []
    for span in map(json.loads, path.read_text().splitlines()) if path.is_file() else ():
        overlap = [(i, begin, finish) for i, (_, begin, finish, _) in enumerate(intervals)
                   if begin < span["end"] and finish > span["start"]]
        match = [i for i, begin, finish in overlap
                 if begin <= span["start"] <= span["end"] <= finish]
        association = "timing_match" if len(overlap) == len(match) == 1 else (
            "ambiguous" if len(overlap) > 1 else "unattributed"
        )
        browser.append({
            "tool": span["tool"], "start_ms": relative(span["start"]), "end_ms": relative(span["end"]),
            "bytes": span["bytes"], "error": span["error"], "association": association,
            "mcp_index": match[0] if association == "timing_match" else None,
        })
    ordered = sorted((max(begin, start), min(finish, end)) for _, begin, finish, _ in intervals)
    cursor = start
    active = 0
    for begin, finish in ordered:
        active += max(0, finish - max(cursor, begin))
        cursor = max(cursor, finish)
    return {"mcp": mcp, "browser": browser,
            "outside_observed_mcp_ms": round((end - start - active) * 1000, 3)}
