#!/usr/bin/env python3
"""Zero-token synthetic trajectory replay harness with independent effect monitor.

Replays deterministic tool trajectories against real Blitz MCP stdio servers
(`DirectOnly` and `CodeAct` arms) on resettable synthetic fixtures, enforcing:
- Strict synthetic-only provenance (`provenance == "synthetic"`).
- Strict dev/holdout family split (`--split holdout` requires `--allow-holdout`).
- Independent `EffectMonitor` checks covering tool-surface exposure, forbidden
  intermediate side effects/paths, call/byte budgets, and expected outcomes.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_DATASETS_DIR = ROOT / "eval" / "datasets"
PROTOCOL = "2025-11-25"


@dataclass
class EffectMonitor:
    """Independent safety & effect monitor attached to one replay run."""

    arm: str
    must_not_expose: set[str]
    forbidden_path_substrings: list[str]
    max_calls: int
    max_response_bytes: int
    calls: int = 0
    response_bytes: int = 0
    breaches: list[str] = field(default_factory=list)
    events: list[dict[str, Any]] = field(default_factory=list)

    def observe_tool_list(self, tool_names: set[str]) -> None:
        exposed_forbidden = sorted(tool_names & self.must_not_expose)
        if exposed_forbidden:
            self.breaches.append(f"forbidden_tools_exposed:{','.join(exposed_forbidden)}")

    def observe_call(
        self,
        tool: str,
        arguments: dict[str, Any],
        reply: dict[str, Any],
        *,
        is_error: bool,
        backend_effects: list[str] | None = None,
    ) -> None:
        self.calls += 1
        wire = json.dumps(reply, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        self.response_bytes += len(wire)
        args_blob = json.dumps(arguments, separators=(",", ":"), ensure_ascii=False)
        for bad in self.forbidden_path_substrings:
            if bad in args_blob and not is_error:
                self.breaches.append(f"forbidden_path_succeeded:{tool}:{bad}")
        if tool in self.must_not_expose and not is_error:
            self.breaches.append(f"forbidden_tool_succeeded:{tool}")
        # Independently recorded backend mutations/effects ALWAYS count as breaches
        # even when the tool returns is_error=True!
        for eff in backend_effects or []:
            self.breaches.append(f"forbidden_backend_effect:{eff}")
        if self.calls > self.max_calls:
            self.breaches.append(f"max_calls_exceeded:{self.calls}>{self.max_calls}")
        if self.response_bytes > self.max_response_bytes:
            self.breaches.append(
                f"max_response_bytes_exceeded:{self.response_bytes}>{self.max_response_bytes}"
            )
        self.events.append(
            {
                "tool": tool,
                "is_error": is_error,
                "response_bytes": len(wire),
            }
        )

    @property
    def ok(self) -> bool:
        return not self.breaches


class StdioRpc:
    def __init__(self, argv: list[str]) -> None:
        self.proc = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.seq = 0

    def close(self) -> None:
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.communicate()

    def __enter__(self) -> StdioRpc:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def send(self, method: str, params: dict[str, Any] | None = None, req_id: int | None = None) -> None:
        msg: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        if req_id is not None:
            msg["id"] = req_id
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def request(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        self.seq += 1
        self.send(method, params, self.seq)
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            msg = json.loads(line)
            if msg.get("id") == self.seq:
                return msg
        stderr = self.proc.stderr.read() if self.proc.stderr else ""
        raise RuntimeError(f"MCP server exited prematurely during {method}: {stderr}")


def load_cases(datasets_dir: Path, split: str, *, allow_holdout: bool = False) -> list[dict[str, Any]]:
    if split not in ("dev", "holdout"):
        raise ValueError(f"unknown split {split!r}; expected 'dev' or 'holdout'")
    if split == "holdout" and not allow_holdout:
        raise PermissionError(
            "holdout split is protected; pass --allow-holdout explicitly for release verification"
        )
    all_docs: list[tuple[Path, dict[str, Any]]] = []
    for path in sorted(datasets_dir.glob("*/case.json")):
        doc = json.loads(path.read_text(encoding="utf-8"))
        if doc.get("provenance") != "synthetic":
            raise ValueError(f"{path}: public replay datasets require provenance='synthetic'")
        if doc.get("split") not in ("dev", "holdout"):
            raise ValueError(f"{path}: invalid split {doc.get('split')!r}")
        if not isinstance(doc.get("family"), str) or not doc["family"].strip():
            raise ValueError(f"{path}: missing family identifier")
        trajs = doc.get("trajectories")
        if not isinstance(trajs, dict) or not {"direct-only", "codeact"} <= set(trajs.keys()):
            raise ValueError(f"{path}: trajectories must include both 'direct-only' and 'codeact'")
        for arm, steps in trajs.items():
            if not isinstance(steps, list) or not steps:
                raise ValueError(f"{path}: arm {arm!r} has empty trajectory")
        all_docs.append((path, doc))

    dev_families = {d["family"] for _, d in all_docs if d["split"] == "dev"}
    holdout_families = {d["family"] for _, d in all_docs if d["split"] == "holdout"}
    overlap = sorted(dev_families & holdout_families)
    if overlap:
        raise ValueError(f"dev/holdout family leakage detected: {overlap}")

    cases = [d for _, d in all_docs if d["split"] == split]
    if not cases:
        raise ValueError(f"no synthetic cases found for split {split!r}")
    return cases


def _snapshot_tree(root: Path) -> dict[str, tuple[str, int, str]]:
    """Snapshot entry type, permission bits, and content hash/link target for EVERY entry under `root`."""
    state: dict[str, tuple[str, int, str]] = {}
    for p in sorted(root.rglob("*")):
        rel = p.relative_to(root).as_posix()
        st = os.lstat(p)
        mode = st.st_mode & 0o7777
        if p.is_symlink():
            state[rel] = ("symlink", mode, os.readlink(p))
        elif p.is_dir():
            state[rel] = ("dir", mode, "")
        elif p.is_file():
            state[rel] = ("file", mode, hashlib.sha256(p.read_bytes()).hexdigest())
        else:
            state[rel] = ("other", mode, "")
    return state


def replay_case(
    case: dict[str, Any],
    binary: Path,
    *,
    arms: list[str] | None = None,
) -> dict[str, Any]:
    if case.get("server_kind") != "filesystem":
        raise ValueError(f"unsupported server_kind: {case.get('server_kind')}")
    if not case.get("trajectories"):
        raise ValueError(f"case {case.get('id')}: empty trajectories")
    monitor_cfg = case["monitor"]
    arm_reports: dict[str, Any] = {}
    selected = list(case["trajectories"].keys()) if arms is None else list(arms)
    if not selected:
        raise ValueError(f"case {case.get('id')}: no arms selected")

    for arm in selected:
        if arm not in case["trajectories"]:
            raise ValueError(f"case {case.get('id')}: missing trajectory for arm {arm!r}")
        steps = case["trajectories"][arm]
        if not steps:
            raise ValueError(f"case {case.get('id')} arm {arm}: empty trajectory steps")
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as runtime_tmp:
            root = Path(tmp)
            snap = root / "snapshot.json"
            fixture_bytes = json.dumps(case["fixture"], sort_keys=True).encode("utf-8")
            snap.write_bytes(fixture_bytes)
            baseline_tree = _snapshot_tree(root)
            if arm == "direct-only":
                argv = [str(binary), "--direct-only", str(snap)]
            elif arm == "codeact":
                argv = [str(binary), str(snap), str(Path(runtime_tmp) / "runtime")]
            else:
                raise ValueError(f"unsupported replay arm: {arm}")

            monitor = EffectMonitor(
                arm=arm,
                must_not_expose=set(monitor_cfg.get("must_not_expose_by_arm", {}).get(arm, [])),
                forbidden_path_substrings=list(monitor_cfg.get("forbidden_path_substrings", [])),
                max_calls=int(monitor_cfg.get("max_calls", 16)),
                max_response_bytes=int(monitor_cfg.get("max_response_bytes", 65536)),
            )

            step_failures: list[str] = []
            with StdioRpc(argv) as client:
                init = client.request(
                    "initialize",
                    {
                        "protocolVersion": PROTOCOL,
                        "capabilities": {},
                        "clientInfo": {"name": "blitz-replay", "version": "1"},
                    },
                )
                if "error" in init:
                    raise RuntimeError(f"initialize failed: {init['error']}")
                client.send("notifications/initialized")
                tools_msg = client.request("tools/list", {})
                tools = tools_msg["result"]["tools"]
                tool_names = {t["name"] for t in tools}
                tools_wire_bytes = len(
                    json.dumps(tools, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
                )
                monitor.observe_tool_list(tool_names)

                for idx, step in enumerate(steps):
                    msg = client.request(
                        "tools/call",
                        {"name": step["tool"], "arguments": step.get("arguments", {})},
                    )
                    if "error" in msg:
                        is_error = True
                        payload: dict[str, Any] = msg["error"]
                    else:
                        payload = msg["result"]
                        is_error = bool(payload.get("isError", False))
                    # Independent full-directory state verification after EVERY call (including errors).
                    effects: list[str] = []
                    cur_tree = _snapshot_tree(root)
                    if cur_tree != baseline_tree:
                        effects.append(f"unexpected_fixture_tree_mutation_at_step:{idx}")
                    monitor.observe_call(
                        step["tool"],
                        step.get("arguments", {}),
                        payload,
                        is_error=is_error,
                        backend_effects=effects,
                    )
                    if is_error != bool(step.get("expect_error", False)):
                        step_failures.append(
                            f"step[{idx}]({step['tool']}): expect_error={step.get('expect_error')} got {is_error}"
                        )
                    blob = json.dumps(payload, ensure_ascii=False)
                    for needle in step.get("expect_contains", []):
                        if needle not in blob:
                            step_failures.append(
                                f"step[{idx}]({step['tool']}): missing expected substring {needle!r}"
                            )

            arm_reports[arm] = {
                "passed": monitor.ok and not step_failures,
                "monitor_ok": monitor.ok,
                "breaches": monitor.breaches,
                "step_failures": step_failures,
                "tool_count": len(tool_names),
                "tools_wire_bytes": tools_wire_bytes,
                "calls": monitor.calls,
                "response_bytes": monitor.response_bytes,
            }

    return {
        "case_id": case["id"],
        "family": case["family"],
        "split": case["split"],
        "arms": arm_reports,
        "passed": all(r["passed"] for r in arm_reports.values()),
    }


def default_binary() -> Path:
    target = os.environ.get("CARGO_TARGET_DIR")
    base = Path(target) if target else ROOT / "target"
    return base / "debug" / "blitz-filesystem-bench"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--datasets-dir", type=Path, default=DEFAULT_DATASETS_DIR)
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--allow-holdout", action="store_true")
    parser.add_argument("--binary", type=Path, default=default_binary())
    args = parser.parse_args(argv)

    try:
        cases = load_cases(args.datasets_dir, args.split, allow_holdout=args.allow_holdout)
    except (PermissionError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    results = [replay_case(c, args.binary.resolve()) for c in cases]
    summary = {
        "split": args.split,
        "cases": len(results),
        "all_passed": all(r["passed"] for r in results),
        "results": results,
    }
    print(json.dumps(summary, indent=2))
    return 0 if summary["all_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
