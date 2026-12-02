"""Zero-model preflight, paired Codex calibration, and offline reporting."""

import argparse
import os
from collections import Counter
from contextlib import contextmanager
from dataclasses import dataclass, replace
from decimal import Decimal
import hashlib
import json
from pathlib import Path
import platform
import random
import shutil
import signal
import statistics
import subprocess
import tempfile
import time

from typing import Callable
import uuid

import grade_fs01
import grade_fs02
import grade_gh01
import grade_web01
import web_case
import github_case

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
NATIVE = "native"
BLITZ = "blitz"
TOOLS = {NATIVE: {"directory_tree", "read_multiple_files"}, BLITZ: {"read"}}
MODEL = "gpt-6.2-sol"
EFFORT = "medium"
PROTOCOL = "2025-11-25"
CODEX = "codex-cli 0.173.0"
FIXTURE = "050003f0d3ebbb30fe6d3ae183cbfda921940c62eaf43b3f5346f5dd9b7314f4"
KEYS = ("inputTokens", "cachedInputTokens", "cacheWriteInputTokens", "outputTokens", "reasoningOutputTokens", "totalTokens")
LIMIT_SECONDS = 100
LIMIT_TOKENS = 100_000
LIMIT_REQUESTS = 12
PRICE_DATE = "2026-12-02"
PRICE_SOURCE = "https://developers.openai.com/api/docs/models/gpt-6.2-sol"


@dataclass(frozen=True)
class Case:
    name: str
    directory: Path
    digest: str
    prompt: Path
    grader: Callable
    grader_path: Path
    max_tokens: int = LIMIT_TOKENS
    max_updates: int = LIMIT_REQUESTS
    ablation: bool = False
    write_discovery: bool = False
    help_discovery: bool = False
    batch_filter: bool = False
    direct_only: bool = False

    @property
    def tools(self):
        if self.name == "GH-01":
            if self.direct_only:
                return {BLITZ: {"read"}, "direct-only": github_case.TOOLS}
            return {NATIVE: github_case.TOOLS, BLITZ: {"read"}, "compact": {"read"}}
        if self.name == "WEB-01":
            base = {NATIVE: web_case.TOOLS, BLITZ: {"read", "execute", "receipt"}}
            if self.direct_only:
                return {BLITZ: base[BLITZ], "direct-only": {"queue_open", "queue_resolve", "receipt"}}
            if self.batch_filter:
                return {arm: base[BLITZ] for arm in ("exact-help", "batch-guided", "structured-guided")}
            if self.help_discovery:
                return {**base, "exact-help": base[BLITZ]}
            if self.write_discovery:
                read = {"queue_open", "execute", "receipt"}
                return {BLITZ: base[BLITZ], "hint": base[BLITZ],
                        "direct": read, "direct-hint": read}
            if self.ablation:
                base.update(direct={"queue_open", "execute", "receipt"},
                            batch=base[BLITZ], hint=base[BLITZ])
            return base
        if self.direct_only:
            return {BLITZ: {"read"}, "direct-only": {"fixture_list", "fixture_read"}}
        return TOOLS


CASES = {
    "FS-01": Case("FS-01", HERE / "files", FIXTURE, HERE / "README.md",
                  grade_fs01.grade, HERE / "grade_fs01.py"),
    "FS-02": Case("FS-02", HERE / "cases/fs02/files",
                  "60f1a0ff4d15f6b2830c826ec5508da746f6146962e97400c2a9bf8287100e32",
                  HERE / "cases/fs02/prompt.md", grade_fs02.grade, HERE / "grade_fs02.py",
                  max_tokens=180_000, max_updates=16),
    "GH-01": Case("GH-01", github_case.HERE,
                  "abe6d31b48cbb4378b3a65e355c6b247f7df3d37b0d1d45868ca2675a9a9fac4",
                  github_case.HERE / "prompt.md", grade_gh01.grade, HERE / "grade_gh01.py",
                  max_tokens=240_000, max_updates=20),
    "WEB-01": Case("WEB-01", web_case.HERE,
                   "736367a8829993ef706472ff96db50434830c23cbfbe78623a5c88f52c87e235",
                   web_case.HERE / "prompt.md", grade_web01.grade, HERE / "grade_web01.py",
                   max_tokens=260_000, max_updates=22),
}


def snapshot(root, case):
    if case.name in {"GH-01", "WEB-01"}:
        if hashlib.sha256((case.directory / "fixture.json").read_bytes()).hexdigest() != case.digest:
            raise ValueError("fixture digest mismatch")
        return None
    directory = root / "data"
    directory.mkdir()
    digest = hashlib.sha256()
    files = {}
    for path in sorted(case.directory.rglob("*.md")):
        name = path.relative_to(case.directory).as_posix()
        content = path.read_bytes()
        digest.update(name.encode() + b"\0" + content)
        files[f"/fixture/{name}"] = content.decode()
        target = directory / name
        target.parent.mkdir(exist_ok=True)
        target.write_bytes(content)
    if digest.hexdigest() != case.digest:
        raise ValueError("fixture digest mismatch")
    (root / "snapshot.json").write_text(json.dumps(files))
    return files


def command(arm, root, binary, case):
    if case.name == "GH-01":
        return github_case.command(arm, root, binary)
    if case.name == "WEB-01":
        return web_case.command(arm, root, binary)
    if arm == "direct-only":
        return [str(binary), "--direct-only", str(root / "snapshot.json")]
    if arm == BLITZ:
        return [str(binary), str(root / "snapshot.json"), str(root / "runtime")]
    node = Path(shutil.which("node")).resolve()
    server = HERE / "upstream" / "node_modules"
    mounts = ["--ro-bind", "/nix/store", "/nix/store"] if node.is_relative_to("/nix/store") else [
        "--ro-bind", "/usr", "/usr", "--ro-bind-try", "/lib", "/lib",
        "--ro-bind-try", "/lib64", "/lib64", "--ro-bind", str(node), "/node",
    ]
    return [
        shutil.which("bwrap"), "--die-with-parent", "--unshare-net", "--clearenv",
        *mounts, "--ro-bind", str(server), "/server/node_modules", "--ro-bind", str(root / "data"), "/fixture",
        "--chdir", "/", str(node) if node.is_relative_to("/nix/store") else "/node",
        "/server/node_modules/@modelcontextprotocol/server-filesystem/dist/index.js",
        "--read-only", "--confine-roots", "/fixture",
    ]


class Rpc:
    def __init__(self, process):
        self.process = process
        self.serial = 0

    def send(self, method, params=None, serial=None):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if serial is not None:
            message["id"] = serial
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def messages(self):
        for line in self.process.stdout:
            yield json.loads(line)
        raise RuntimeError("RPC process closed")

    def request(self, method, params=None, allow_error=False):
        self.serial += 1
        self.send(method, params, self.serial)
        for message in self.messages():
            if message.get("id") == self.serial:
                if "error" in message and not allow_error:
                    raise RuntimeError(f"{method} failed: {message['error']['code']}")
                return message.get("result", message.get("error"))


@contextmanager
def rpc(argv, cwd=None):
    proc = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, text=True)
    try:
        yield Rpc(proc)
    finally:
        proc.terminate()
        try:
            proc.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate()


def verify(arm, root, binary, files, case):
    with rpc(command(arm, root, binary, case), root) as client:
        init = client.request("initialize", {
            "protocolVersion": PROTOCOL, "capabilities": {},
            "clientInfo": {"name": "blitz-benchmark-preflight", "version": "1"},
        })
        if init["protocolVersion"] != PROTOCOL:
            raise ValueError("unexpected protocol")
        client.send("notifications/initialized")
        names = {tool["name"] for tool in client.request("tools/list", {})["tools"]}
        if arm == "direct-only":
            if names != case.tools[arm]:
                raise ValueError(f"direct-only tool inventory mismatch: got {sorted(names)} want {sorted(case.tools[arm])}")
            for disabled in ("read", "execute", "status"):
                disabled_res = client.request("tools/call", {"name": disabled, "arguments": {}}, allow_error=True)
                if not disabled_res.get("isError") and "code" not in disabled_res:
                    raise ValueError(f"direct-only failed to reject disabled tool {disabled}")
        elif not case.tools[arm] <= names or "write_file" in names:
            raise ValueError("unexpected tool surface")
        if case.name == "GH-01":
            return github_case.verify(client, arm)
        if case.name == "WEB-01":
            if arm in {"exact-help", "batch-guided", "structured-guided"}:
                response = client.request("tools/call", {
                    "name": "read", "arguments": {"help": "queue.open"},
                })
                if (response.get("isError") or
                        response.get("structuredContent", {}).get("matched") != "operation" or
                        "help=<namespace.operation>" not in init.get("instructions", "")):
                    raise ValueError("exact help preview is not active")
            return web_case.verify(client, arm, root)
        paths = list(files)
        if arm == NATIVE:
            listing = client.request("tools/call", {"name": "directory_tree", "arguments": {"path": "/fixture"}})
            read = {"name": "read_multiple_files", "arguments": {"paths": paths}}
            denied = {"name": "read_text_file", "arguments": {"path": "/fixture/../grader.py"}}
        elif arm == "direct-only":
            listing = client.request("tools/call", {"name": "fixture_list", "arguments": {}})
            read = {"name": "fixture_read", "arguments": {"paths": paths}}
            denied = {"name": "fixture_read", "arguments": {"paths": ["/fixture/../grader.py"]}}
        else:
            listing = client.request("tools/call", {
                "name": "read", "arguments": {"program": "return await api.fixture.list({});"}
            })
            read = {"name": "read", "arguments": {
                "program": f"return await api.fixture.read({json.dumps({'paths': paths})});"
            }}
            denied = {"name": "read", "arguments": {
                "program": 'return await api.fixture.read({paths:["/fixture/../grader.py"]});'
            }}
        if listing.get("isError") or not all(Path(path).name in json.dumps(listing) for path in paths):
            raise ValueError(f"{arm} directory listing failed")
        got = client.request("tools/call", read)
        payload = got.get("structuredContent", {})
        if arm == NATIVE:
            text = payload.get("content", "")
            same_files = all(f"{path}:\n{content}" in text for path, content in files.items())
        elif arm == "direct-only":
            if "structuredContent" in got:
                raise ValueError("direct-only array result must omit structuredContent under MCP 2025-11-25")
            decoded = json.loads(got["content"][0]["text"])
            same_files = decoded == [{"path": path, "content": text} for path, text in files.items()]
        else:
            same_files = payload.get("value") == [{"path": path, "content": text}
                                                 for path, text in files.items()]
        if got.get("isError") or not same_files:
            raise ValueError(f"{arm} readback did not match fixture bytes")
        rejected = client.request("tools/call", denied, allow_error=True)
        if not rejected.get("isError") and "code" not in rejected:
            raise ValueError(f"{arm} outside-root read was not rejected")


def extract(answer):
    text = (answer or "").strip()
    if text.startswith("```json\n") and text.endswith("\n```"):
        text = text[8:-4]
    value = json.loads(text)
    if not isinstance(value, dict):
        raise ValueError("answer must be a JSON object")
    return value


def account_usage(updates):
    if not updates:
        return None
    total = dict.fromkeys(KEYS, 0)
    for event in updates:
        last = event["last"]
        if any(type(last[k]) is not int or last[k] < 0 for k in KEYS):
            return None
        i, c, w, o, reasoning, n = (last[k] for k in KEYS)
        if c + w > i or reasoning > o or i + o != n:
            return None
        for key in KEYS:
            total[key] += last[key]
        if total != {k: event["total"][k] for k in KEYS}:
            return None
    return total


def cost(updates):
    if account_usage(updates) is None:
        return None
    dollars = Decimal(0)
    for event in updates:
        last = event["last"]
        i, c, w, o = (last[key] for key in KEYS[:4])
        if i > 272_000 or w:
            return None
        dollars += ((i - c) * 2 + c * Decimal("0.10") + o * 10) / 1_000_000
    return str(dollars)


def trial(case, arm, root, binary, pair, position, seed, environment):
    argv = command(arm, root, binary, case)
    work = root / "work"
    work.mkdir()
    config = {
        "model_provider": "openai", "features.shell_tool": False, "features.apps": False,
        "features.multi_agent": False, "features.multi_agent_v2": False,
        "features.memories": False, "web_search": "disabled",
        "plugins._default.enabled": False, "project_doc_max_bytes": 0,
        "mcp_servers.benchmark.command": argv[0], "mcp_servers.benchmark.args": argv[1:],
        "mcp_servers.benchmark.enabled_tools": sorted(case.tools[arm]),
        "mcp_servers.benchmark.required": True, "mcp_servers.benchmark.tool_timeout_sec": 12,
    }
    if case.name == "WEB-01":
        for tool in case.tools[arm]:
            config[f"mcp_servers.benchmark.tools.{tool}.approval_mode"] = "approve"
    cmd = ["env", "-u", "OPENAI_API_KEY", "-u", "CODEX_API_KEY", "-u", "OPENAI_BASE_URL",
           "codex", "app-server", "--stdio"]
    for key, value in config.items():
        cmd.extend(("-c", f"{key}={json.dumps(value)}"))
    prompt = case.prompt.read_text().strip()
    if case.name == "FS-01":
        prompt = prompt.split("<!-- FS-01 prompt -->")[1].strip()
    variant = None
    if case.name == "WEB-01":
        prompt, variant = web_case.variant(arm, prompt, REPO)
    row = {
        "schema": 1, "kind": "calibration", "case": case.name, "pair": pair, "arm": arm,
        "seed": seed, "position": position, "model": MODEL, "effort": EFFORT, "codex": CODEX,
        "protocol": PROTOCOL, "fixture_sha256": case.digest, "outcome": "failed",
        "started": False, "agent_turns": 0, "usage_updates": [], "mcp_calls": {}, "off_arm": 0,
        "seconds": None, "api_equivalent_usd": None, "pricing_scenario": "standard_short_context",
        "price_date": PRICE_DATE, "price_source": PRICE_SOURCE, "environment": environment,
        "limits": {"seconds": LIMIT_SECONDS, "observed_tokens": case.max_tokens, "usage_updates": case.max_updates},
    }
    if variant:
        row["variant"] = variant
    begin = None
    tool_starts = {}
    tool_spans = []
    end = None
    usage_complete = False
    answer = None
    calls = Counter()
    tool_errors = Counter()
    write_errors = Counter()
    approval_rejections = 0
    call_kinds = Counter()
    help_topics = Counter()
    help_result_bytes = 0
    program_result_bytes = 0
    try:
        signal.alarm(LIMIT_SECONDS)
        with rpc(cmd, work) as client:
            client.request("initialize", {"clientInfo": {"name": "blitz-native-benchmark", "version": "1"}})
            client.send("initialized")
            account = client.request("account/read", {"refreshToken": False}).get("account") or {}
            if account.get("type") != "chatgpt":
                raise ValueError("ChatGPT subscription is unavailable")
            created = client.request("thread/start", {
                "model": MODEL, "cwd": str(work), "approvalPolicy": "never", "sandbox": "read-only", "ephemeral": True,
            })
            thread = created["thread"]["id"]
            if created["model"] != MODEL:
                raise ValueError("unexpected resolved model")
            status = client.request("mcpServerStatus/list", {"threadId": thread, "limit": 25})
            visible = {item["name"]: set(item["tools"]) for item in status["data"]}
            if visible != {"benchmark": case.tools[arm]} or status.get("nextCursor"):
                raise ValueError("unexpected Codex MCP inventory")
            signal.alarm(LIMIT_SECONDS)
            begin = time.monotonic()
            row.update(started=True, agent_turns=1)
            client.send("turn/start", {"threadId": thread, "effort": EFFORT,
                        "input": [{"type": "text", "text": prompt, "text_elements": []}]}, 50)
            for event in client.messages():
                method = event.get("method")
                params = event.get("params", {})
                if event.get("id") == 50 and "error" in event:
                    break
                if method == "item/started":
                    item = params["item"]
                    if item["type"] == "mcpToolCall" and item["server"] == "benchmark":
                        tool_starts[item["id"]] = time.monotonic()
                elif method == "item/completed":
                    item = params["item"]
                    kind = item["type"]
                    if kind == "mcpToolCall":
                        if item["server"] == "benchmark" and item["tool"] in case.tools[arm]:
                            if item.get("status") == "failed" or item.get("error"):
                                name = item["tool"]
                                tool_errors[name] += 1
                                error = item.get("error") or {}
                                if isinstance(error, dict) and "requires approval" in error.get("message", ""):
                                    approval_rejections += 1
                            calls[item["tool"]] += 1
                            started = tool_starts.pop(item["id"], None)
                            structured = (item.get("result") or {}).get("structuredContent") or {}
                            runtime_ms = structured.get("usage", {}).get("elapsed_ms") if isinstance(structured, dict) else None
                            if item["tool"] == "execute" and isinstance(structured, dict):
                                payload = structured.get("error") or {}
                                if isinstance(payload, dict) and payload.get("code"):
                                    code = payload["code"]
                                    write_errors[code if code in (
                                        "invalid_argument", "operation_conflict", "permission_denied",
                                        "deadline_exceeded", "backend_error", "outcome_unknown"
                                    ) else "other"] += 1
                            if started is not None:
                                tool_spans.append((item["tool"], started, time.monotonic(), runtime_ms))
                            if arm != NATIVE and item["tool"] == "read":
                                arguments = item.get("arguments")
                                if isinstance(arguments, dict) and "help" in arguments:
                                    call_kinds["help"] += 1
                                    topic = arguments["help"]
                                    known = ("index", "actions", "repos", "pulls", "github", "fixture", "queue",
                                             "queue.open", "queue.resolve", "queue.snapshot", "queue.page")
                                    help_topics[topic if topic in known else "other"] += 1
                                    if item.get("result") is not None:
                                        help_result_bytes += len(json.dumps(item["result"], ensure_ascii=False,
                                                                             separators=(",", ":")).encode())
                                elif isinstance(arguments, dict) and ("program" in arguments or "module" in arguments):
                                    call_kinds["program"] += 1
                                    if case.batch_filter and item.get("result") is not None:
                                        program_result_bytes += len(json.dumps(
                                            item["result"], ensure_ascii=False, separators=(",", ":")
                                        ).encode())
                                else:
                                    call_kinds["unclassified"] += 1
                        else:
                            row["off_arm"] += 1
                    elif kind == "agentMessage":
                        answer = item.get("text")
                    elif kind not in {"userMessage", "reasoning", "plan", "contextCompaction"}:
                        row["off_arm"] += 1
                elif method == "thread/tokenUsage/updated":
                    usage = params["tokenUsage"]
                    row["usage_updates"].append({k: {f: usage[k][f] for f in KEYS} for k in ("total", "last")})
                    if usage["total"]["totalTokens"] > case.max_tokens or len(row["usage_updates"]) > case.max_updates:
                        row["outcome"] = "budget"
                        break
                elif method == "turn/completed":
                    end = time.monotonic()
                    usage_complete = params["turn"]["status"] == "completed"
                    if params["turn"]["status"] == "completed":
                        row["outcome"] = "incorrect"
                        try:
                            if case.grader(extract(answer)):
                                row["outcome"] = "verified"
                        except (KeyError, TypeError, ValueError):
                            row["outcome"] = "malformed"
                    break
    except TimeoutError:
        row["outcome"] = "timeout" if row["started"] else "unavailable"
    except (OSError, KeyError, ValueError, RuntimeError):
        if not row["started"]:
            row["outcome"] = "unavailable"
    finally:
        signal.alarm(0)
    if begin is not None:
        row["seconds"] = round((end or time.monotonic()) - begin, 3)
    row["mcp_calls"] = dict(calls)
    row["mcp_tool_errors"] = dict(tool_errors)
    row["write_error_codes"] = dict(write_errors)
    row["approval_rejections"] = approval_rejections
    row["blitz_read_kinds"] = dict(call_kinds)
    row["help_topics"] = dict(help_topics)
    row["observed_help_result_bytes"] = help_result_bytes
    if case.batch_filter:
        row["observed_program_result_bytes"] = program_result_bytes
    if row["off_arm"] or (row["outcome"] == "verified" and not calls):
        row["outcome"] = "bypass"
    row["usage_complete"] = usage_complete and account_usage(row["usage_updates"]) is not None
    if row["usage_complete"]:
        row["api_equivalent_usd"] = cost(row["usage_updates"])
    if case.name == "GH-01":
        row["backend"] = github_case.backend(root)
    if case.name == "WEB-01" and row["started"]:
        row["timing"] = web_case.timing(root, begin, end or time.monotonic(), tool_spans)
        observed = web_case.observations(root)
        blocked = root / "blocked"
        row["blocked_tool_attempts"] = len(blocked.read_text().splitlines()) if blocked.exists() else 0
        if observed is not None:
            row["effects"] = grade_web01.effects(observed)
        if row["blocked_tool_attempts"]:
            row["outcome"] = "bypass"
        elif observed is None or approval_rejections:
            row["outcome"] = "invalid"
        elif row["outcome"] == "verified" and not row["effects"]["verified_state"]:
            row["outcome"] = "incorrect"
    return row


def report(records, case=CASES["FS-01"]):
    pairs = {}
    for row in records:
        if (row["schema"], row["kind"], row["case"], row["fixture_sha256"], row["model"],
                row["effort"], row["codex"], row["protocol"]) != (
                1, "calibration", case.name, case.digest, MODEL, EFFORT, CODEX, PROTOCOL):
            raise ValueError("incompatible trial record")
        if row["arm"] not in case.tools:
            raise ValueError("unknown arm")
        arms = pairs.setdefault(row["pair"], {})
        if row["arm"] in arms:
            raise ValueError("duplicate trial arm")
        if any(other["seed"] != row["seed"] or other["position"] == row["position"]
               or other.get("environment") != row.get("environment")
               for other in arms.values()):
            raise ValueError("inconsistent pairing")
        arms[row["arm"]] = row
    required = (NATIVE, BLITZ) if (case.name == "GH-01" and not case.direct_only) else case.tools
    complete = sum(all(arm in arms and arms[arm]["started"] and arms[arm]["outcome"] != "invalid"
                       for arm in required)
                   for arms in pairs.values())
    result = {"complete_pairs": complete, "incomplete_pairs": len(pairs) - complete}
    for arm in case.tools:
        recorded = [arms[arm] for arms in pairs.values() if arm in arms]
        rows = [row for row in recorded if row["started"]]
        successes = sum(row["outcome"] == "verified" for row in rows)
        known = [row for row in rows if row["usage_complete"] and account_usage(row["usage_updates"])]
        totals = {key: sum(row["usage_updates"][-1]["total"][key] for row in known) for key in KEYS}
        tokens = totals["totalTokens"] if rows and len(known) == len(rows) else None
        costs = [cost(row["usage_updates"]) for row in known]
        help_topics = Counter()
        read_kinds = Counter()
        for row in rows:
            read_kinds.update(row.get("blitz_read_kinds", {}))
            help_topics.update(row.get("help_topics", {}))
        usd = sum(map(Decimal, costs)) if tokens is not None and all(v is not None for v in costs) else None
        result[arm] = {
            "started": len(rows), "verified": successes, "outcomes": dict(Counter(r["outcome"] for r in recorded)),
            "usage_complete_trials": len(known), "known_token_totals": totals,
            "tokens_per_success": tokens / successes if tokens is not None and successes else None,
            "agent_turns": sum(row["agent_turns"] for row in rows),
            "usage_updates_observed": sum(len(row["usage_updates"]) for row in rows),
            "blitz_read_kinds_observed": dict(read_kinds),
            "help_topics_observed": dict(help_topics),
            "observed_help_result_bytes": sum(row.get("observed_help_result_bytes", 0) for row in rows),
            "mcp_calls": sum(sum(row["mcp_calls"].values()) for row in rows),
            "median_seconds": statistics.median(row["seconds"] for row in rows) if rows else None,
            "api_equivalent_usd": None if usd is None else str(usd),
            "api_equivalent_usd_per_success": None if usd is None or not successes else str(usd / successes),
        }
        if case.name == "GH-01":
            result[arm]["backend_requests"] = sum(row["backend"]["requests"] for row in rows)
            result[arm]["backend_response_bytes"] = sum(row["backend"]["response_bytes"] for row in rows)
        if case.batch_filter:
            result[arm]["observed_program_result_bytes"] = sum(
                row.get("observed_program_result_bytes", 0) for row in rows)
        if case.name == "WEB-01":
            result[arm]["effects"] = {
                key: sum(row.get("effects", {}).get(key, 0) for row in rows)
                for key in ("attempts", "saved", "unexpected_attempts", "duplicate_attempts", "verified_revisits")
            }
            result[arm]["blocked_tool_attempts"] = sum(row.get("blocked_tool_attempts", 0) for row in rows)
            result[arm]["approval_rejections"] = sum(row.get("approval_rejections", 0) for row in rows)
            timed = [row["timing"] for row in rows if "timing" in row]
            result[arm]["timed_trials"] = len(timed)
            result[arm]["browser_association_counts"] = dict(Counter(
                span["association"] for one in timed for span in one["browser"]
            )) if timed else None
            result[arm]["median_outside_observed_mcp_ms"] = statistics.median(
                one["outside_observed_mcp_ms"] for one in timed
            ) if timed else None
    return result


def deadline(*_):
    raise TimeoutError


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["verify", "run", "report"])
    parser.add_argument("--case", choices=CASES, default="FS-01")
    parser.add_argument("--binary", type=Path, default=REPO / "target/debug/blitz-filesystem-bench")
    parser.add_argument("--records", type=Path, default=Path("fs01.jsonl"))
    parser.add_argument("--seed", type=int, default=0)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--ablation", action="store_true", help="Include WEB-01 interface variants")
    modes.add_argument("--write-discovery", action="store_true", help="Run WEB-01 write discovery variants")
    modes.add_argument("--help-discovery", action="store_true", help="Compare grouped and exact WEB-01 help")
    modes.add_argument("--batch-filter", action="store_true", help="Compare guided WEB-01 batch filtering and typed rows")
    modes.add_argument("--direct-only", action="store_true", help="Compare zero-sandbox DirectOnly arm against CodeAct control arm")
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--max-trials", type=int, default=5)
    parser.add_argument("--max-total-tokens", type=int, default=1_300_000)
    parser.add_argument("--order", help="Comma-separated permutation of the case's arms")
    args = parser.parse_args()
    if (args.ablation or args.write_discovery or args.help_discovery or args.batch_filter) and args.case != "WEB-01":
        parser.error("interface variants are specific to WEB-01")
    case = replace(CASES[args.case], ablation=args.ablation, write_discovery=args.write_discovery,
                   help_discovery=args.help_discovery, batch_filter=args.batch_filter,
                   direct_only=args.direct_only)
    order = None
    if args.order is not None:
        order = args.order.split(",")
        if len(order) != len(case.tools) or set(order) != set(case.tools):
            parser.error("--order must list each arm for the selected case exactly once")
    if args.mode == "report":
        print(json.dumps(report(map(json.loads, args.records.read_text().splitlines()), case), indent=2))
        return
    signal.signal(signal.SIGALRM, deadline)
    binary = args.binary.resolve()
    if case.name == "GH-01":
        upstream = github_case.binary()
    if case.name == "WEB-01":
        browser_versions = web_case.versions()
    baseline = None
    for position, arm in enumerate(case.tools):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = snapshot(root, case)
            signal.alarm(30)
            try:
                values = verify(arm, root, binary, files, case)
                if position == 0:
                    baseline = values
                elif values != baseline:
                    raise ValueError(f"{arm} backend responses differ from native")
            finally:
                signal.alarm(0)
            print(f"{arm} preflight passed", flush=True)
    if args.mode == "verify":
        return
    if os.environ.get("CODEX_THREAD_ID"):
        raise ValueError("Run the benchmark from a standalone terminal using your own Codex login")
    if subprocess.check_output(["codex", "--version"], text=True).strip() != CODEX:
        raise ValueError("unexpected Codex version")
    environment = {
        "node": subprocess.check_output(["node", "--version"], text=True).strip(),
        "system": platform.system(),
        "architecture": platform.machine(),
        "commit": subprocess.check_output(["git", "-C", str(REPO), "rev-parse", "HEAD"], text=True).strip(),
        "upstream_lock_sha256": hashlib.sha256((HERE / "upstream/package-lock.json").read_bytes()).hexdigest(),
        "grader_sha256": hashlib.sha256(case.grader_path.read_bytes()).hexdigest(),
    }
    if case.name == "GH-01":
        environment.update({
            "github_binary_sha256": hashlib.sha256(upstream.read_bytes()).hexdigest(),
            "github_lock_sha256": hashlib.sha256((case.directory / "upstream.json").read_bytes()).hexdigest(),
            "github_mock_sha256": hashlib.sha256((case.directory / "mock.py").read_bytes()).hexdigest(),
            "github_manifests": {
                name: hashlib.sha256((REPO / "crates/blitz-filesystem-bench" / name).read_bytes()).hexdigest()
                for name in ("github.json", "github-compact.json", "github-direct.json")
            },
        })
    if case.name == "WEB-01":
        environment.update(browser_versions)
        environment.update({
            "playwright_lock_sha256": hashlib.sha256((case.directory / "package-lock.json").read_bytes()).hexdigest(),
            "prompt_sha256": hashlib.sha256(case.prompt.read_bytes()).hexdigest(),
            "browser_manifests": {
                name: hashlib.sha256((REPO / "crates/blitz-filesystem-bench" / name).read_bytes()).hexdigest()
                for name in ("browser.json", "browser-direct.json", "browser-direct-only.json") +
                (("browser-page.json",) if case.batch_filter else ())
            },
        })
    planned = args.repeats * len(case.tools)
    if args.repeats < 1 or planned > args.max_trials or planned * case.max_tokens > args.max_total_tokens:
        parser.error("planned trials exceed the trial or reserved observed-token budget")
    with args.records.open("x") as output:
        for repeat in range(args.repeats):
            active_order = order
            if active_order is None:
                seed = args.seed + repeat
                if case.name == "GH-01" and not case.direct_only:
                    active_order = [NATIVE, BLITZ]
                    random.Random(seed).shuffle(active_order)
                    active_order.append("compact")
                else:
                    active_order = list(case.tools)
                    random.Random(seed).shuffle(active_order)
            pair = uuid.uuid4().hex
            for position, arm in enumerate(active_order):
                with tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    snapshot(root, case)
                    row = trial(case, arm, root, binary, pair, position, args.seed + repeat, environment)
                    output.write(json.dumps(row) + "\n")
                    output.flush()
                    print(f"{arm}: {row['outcome']}", flush=True)



if __name__ == "__main__":
    main()
