"""Measure verified WEB-01 actions without making model requests."""

import argparse
from collections import Counter
from dataclasses import replace
import json
from pathlib import Path
import random
import signal
import statistics
import subprocess
import tempfile
import time

from run import CASES, PROTOCOL, REPO, command, deadline, rpc, snapshot
import web_case


def discovery_profile(client, arm):
    selectors = ("index", "queue") if arm == "blitz" else (
        "index", "queue.open", "queue.resolve"
    )
    calls = []
    for selector in selectors:
        start = time.monotonic()
        reply = client.request("tools/call", {"name": "read", "arguments": {"help": selector}})
        elapsed_ms = (time.monotonic() - start) * 1000
        payload = reply["structuredContent"]
        if reply.get("isError") or not payload.get("revision"):
            raise ValueError(f"help failed for {selector}")
        if selector == "index":
            if not any(topic["topic"] == "queue" for topic in payload["index"]):
                raise ValueError("help index is missing queue")
        if selector in {"queue", "queue.open"} and "function open(" not in payload["declarations"]:
            raise ValueError("help is missing the open signature")
        if selector in {"queue", "queue.resolve"} and not any(
            action["name"] == "queue.resolve" for action in payload["actions"]
        ):
            raise ValueError("help is missing the resolve contract")
        if arm == "exact-help" and selector != "index" and (
            payload.get("matched") != "operation" or payload.get("operation") != selector
        ):
            raise ValueError("expected one operation; check the benchmark preview feature")
        calls.append({
            "selector": selector,
            "payload_bytes": len(web_case.text_result(reply).encode()),
            "elapsed_ms": round(elapsed_ms, 3),
        })
    return calls


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repeats", type=int, default=3, choices=range(1, 11))
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--binary", type=Path, default=REPO / "target/debug/blitz-filesystem-bench")
    parser.add_argument("--help-discovery", action="store_true",
                        help="Compare grouped and exact help with the same browser workflow")
    args = parser.parse_args()
    case = replace(CASES["WEB-01"], ablation=True)
    versions = web_case.versions()
    signal.signal(signal.SIGALRM, deadline)
    results = []
    arms = ("blitz", "exact-help") if args.help_discovery else ("native", "blitz", "direct", "batch")
    for repeat in range(args.repeats):
        order = list(arms)
        random.Random(args.seed + repeat).shuffle(order)
        for position, arm in enumerate(order):
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                snapshot(root, case)
                signal.alarm(30)
                try:
                    started = time.monotonic()
                    with rpc(command(arm, root, args.binary.resolve(), case)) as client:
                        init = client.request("initialize", {
                            "protocolVersion": PROTOCOL, "capabilities": {},
                            "clientInfo": {"name": "blitz-web-profile", "version": "1"},
                        })
                        if init["protocolVersion"] != PROTOCOL:
                            raise ValueError("unexpected MCP protocol")
                        client.send("notifications/initialized")
                        counts = Counter()
                        request = client.request

                        def instrument(method, params):
                            if method == "tools/call":
                                counts[params["name"]] += 1
                            return request(method, params)

                        client.request = instrument
                        initialized = time.monotonic()
                        discovery = {}
                        if args.help_discovery:
                            instructions = init.get("instructions", "")
                            if arm == "exact-help" and "help=<namespace.operation>" not in instructions:
                                raise ValueError("exact help instructions were not advertised")
                            discovery = {
                                "verified_state": True,
                                "instructions_bytes": len(instructions.encode()),
                                "help_calls": discovery_profile(client, arm),
                            }
                            counts.clear()
                        begin = time.monotonic()
                        web_case.verify(client, arm, root, timing_only=True)
                        end = time.monotonic()
                    results.append({
                        "arm": arm, "repeat": repeat + 1, "position": position,
                        "initialize_ms": round((initialized - started) * 1000, 3),
                        "actions_ms": round((end - begin) * 1000, 3),
                        "mcp_calls": dict(counts), **discovery,
                    })
                finally:
                    signal.alarm(0)
    summary = {arm: statistics.median(row["actions_ms"] for row in results if row["arm"] == arm)
               for arm in arms}
    outcome = {"case": "WEB-01", "seed": args.seed, "versions": versions,
               "median_actions_ms": summary, "trials": results}
    if args.help_discovery:
        outcome["commit"] = subprocess.check_output(
            ["git", "-C", str(REPO), "rev-parse", "HEAD"], text=True
        ).strip()
        outcome["fixture_sha256"] = case.digest
        outcome["versions"]["node"] = subprocess.check_output(
            ["node", "--version"], text=True
        ).strip()
    print(json.dumps(outcome, indent=2))


if __name__ == "__main__":
    main()
