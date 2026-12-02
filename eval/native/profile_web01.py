"""Measure verified WEB-01 actions without making model requests."""

import argparse
from collections import Counter
from dataclasses import replace
import json
from pathlib import Path
import random
import signal
import statistics
import tempfile
import time

from run import CASES, PROTOCOL, REPO, command, deadline, rpc, snapshot
import web_case


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repeats", type=int, default=3, choices=range(1, 11))
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--binary", type=Path, default=REPO / "target/debug/blitz-filesystem-bench")
    args = parser.parse_args()
    case = replace(CASES["WEB-01"], ablation=True)
    versions = web_case.versions()
    signal.signal(signal.SIGALRM, deadline)
    results = []
    for repeat in range(args.repeats):
        order = ["native", "blitz", "direct", "batch"]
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
                        begin = time.monotonic()
                        web_case.verify(client, arm, root, timing_only=True)
                        end = time.monotonic()
                    results.append({
                        "arm": arm, "repeat": repeat + 1, "position": position,
                        "initialize_ms": round((begin - started) * 1000, 3),
                        "actions_ms": round((end - begin) * 1000, 3),
                        "mcp_calls": dict(counts),
                    })
                finally:
                    signal.alarm(0)
    summary = {arm: statistics.median(row["actions_ms"] for row in results if row["arm"] == arm)
               for arm in ("native", "blitz", "direct", "batch")}
    print(json.dumps({"case": "WEB-01", "seed": args.seed, "versions": versions,
                      "median_actions_ms": summary, "trials": results}, indent=2))


if __name__ == "__main__":
    main()
