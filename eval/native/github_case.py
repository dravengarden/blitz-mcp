"""GH-01 launch and model-free parity checks against the stock tool surface."""

import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

from grade_gh01 import APP, DEP

HERE = Path(__file__).resolve().parent / "cases/gh01"
TOOLS = {"actions_list", "get_job_logs", "pull_request_read", "get_commit"}
OPERATIONS = {
    "actions_list": ("actions.list", "github.actions_list"),
    "get_job_logs": ("actions.logs", "github.job_logs"),
    "pull_request_read": ("pulls.read", "github.pull_read"),
    "get_commit": ("repos.commit", "github.commit"),
}


def binary():
    path = HERE / ".upstream/github-mcp-server"
    if not path.is_file():
        raise ValueError("run cases/gh01/prepare.py first")
    lock = json.loads((HERE / "upstream.json").read_text())
    version = subprocess.check_output([str(path), "--version"], text=True)
    if f"Version: {lock['version']}\nCommit: {lock['commit']}\n" not in version:
        raise ValueError("GitHub MCP version mismatch")
    expected = lock["binary_sha256"]
    if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        raise ValueError("GitHub MCP checksum mismatch")
    return path


def command(arm, root, blitz):
    upstream = [
        shutil.which("bwrap"), "--die-with-parent", "--unshare-net", "--ro-bind", "/", "/",
        "--bind", str(root), str(root), "--dev-bind", "/dev", "/dev",
        "--chdir", str(root), sys.executable, str(HERE / "launch.py"),
        str(HERE / ".upstream/github-mcp-server"), str(root),
    ]
    if arm == "native":
        return upstream
    if arm == "direct-only":
        return [str(blitz), "--github", "direct-only", *upstream]
    return [str(blitz), "--github", arm, str(root / "runtime"), *upstream]


def call(client, arm, name, arguments):
    if arm in {"native", "direct-only"}:
        request = {"name": name, "arguments": arguments}
    else:
        operation = OPERATIONS[name][arm == "compact"]
        request = {"name": "read", "arguments": {
            "program": f"return await api.{operation}({json.dumps(arguments)});",
        }}
    return client.request("tools/call", request)


def backend(root):
    audit = root / "backend.jsonl"
    rows = [json.loads(line) for line in audit.read_text().splitlines()] if audit.is_file() else []
    return {
        "requests": len(rows),
        "response_bytes": sum(row["bytes"] for row in rows),
        "error_responses": sum(row["status"] >= 400 for row in rows),
    }


def verify(client, arm):
    repo = {"owner": "northstar", "repo": "relay"}
    dependency = {**repo, "repo": "schema"}
    checks = [
        ("actions_list", {**repo, "method": "list_workflow_runs", "page": 1, "perPage": 2}, "6231"),
        ("actions_list", {**repo, "method": "list_workflow_runs", "page": 2, "perPage": 2}, "6200"),
        ("actions_list", {**repo, "method": "list_workflow_jobs", "resource_id": "6200",
                          "workflow_jobs_filter": {"filter": "all"}}, "9001"),
        ("get_job_logs", {**repo, "job_id": 9001, "return_content": True}, "SCHEMA_REQUIRED_REGION"),
        ("pull_request_read", {**repo, "method": "get", "pullNumber": 81}, DEP),
        ("get_commit", {**repo, "sha": APP}, APP),
        ("pull_request_read", {**dependency, "method": "get", "pullNumber": 42}, DEP),
        ("get_commit", {**dependency, "sha": DEP}, DEP),
    ]
    values = []
    for name, arguments, expected in checks:
        result = call(client, arm, name, arguments)
        if result.get("isError") or expected not in json.dumps(result):
            raise ValueError(f"{arm} {name} parity check failed")
        if arm == "native":
            values.append(json.loads(result["content"][0]["text"]))
        elif arm == "direct-only":
            if "structuredContent" in result:
                raise ValueError("direct-only string result must omit structuredContent under MCP 2025-11-25")
            values.append(json.loads(json.loads(result["content"][0]["text"])))
        else:
            values.append(json.loads(result["structuredContent"]["value"]))
    rejected = call(client, arm, "get_commit", {**repo, "owner": "outside", "sha": APP})
    if not rejected.get("isError"):
        raise ValueError(f"{arm} accepted out-of-scope repository")
    return values
