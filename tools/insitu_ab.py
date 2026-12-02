#!/usr/bin/env python3
"""Unit-consistent in-situ production A/B session assignment and cluster reporting.

Enforces statistical and protocol discipline for live MCP surface A/B tests:
- Deterministic, seeded session-level assignment BEFORE outcomes via HMAC-SHA256
  (fixed for the entire session lifetime across reconnects so MCP 2026-07-28
  tool lists never drift mid-session).
- Joins server telemetry (`blitz_observe_v1`) and local transcript summaries
  (`blitz_transcript_summary_v1`) strictly on local opaque `session_id`.
- Deduplicates resumed sessions into one session-level randomization unit.
- Reports coverage gaps (unjoined sessions) and proxy metrics separately.
- Computes session-cluster summary metrics and immediately emits `halt_safety`
  on any confirmed safety breach.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import random
import statistics
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any

HALT_SAFETY = "halt_safety"
DIAGNOSTIC = "diagnostic"
READY = "ready_for_decision_rule"


def assign_session(
    *,
    experiment_id: str,
    session_id: str,
    salt: str,
    arms: tuple[str, str] = ("baseline", "candidate"),
    candidate_share: float = 0.5,
) -> str:
    """Deterministically assign one session to an arm before outcomes."""
    if not (0.0 <= candidate_share <= 1.0):
        raise ValueError("candidate_share must be within [0.0, 1.0]")
    digest = hmac.new(
        salt.encode("utf-8"),
        f"{experiment_id}:{session_id}".encode("utf-8"),
        hashlib.sha256,
    ).digest()
    bucket = int.from_bytes(digest[:8], "big") / float(1 << 64)
    return arms[1] if bucket < candidate_share else arms[0]


def bootstrap_mean_diff_ci(
    baseline_vals: list[float],
    candidate_vals: list[float],
    *,
    resamples: int = 1000,
    seed: int = 42,
) -> list[float] | None:
    """95% percentile bootstrap CI for (mean(candidate) - mean(baseline)) over session clusters."""
    if not baseline_vals or not candidate_vals:
        return None
    rng = random.Random(seed)
    n_b, n_c = len(baseline_vals), len(candidate_vals)
    diffs: list[float] = []
    for _ in range(resamples):
        mb = sum(baseline_vals[rng.randrange(n_b)] for _ in range(n_b)) / n_b
        mc = sum(candidate_vals[rng.randrange(n_c)] for _ in range(n_c)) / n_c
        diffs.append(mc - mb)
    diffs.sort()
    lo = diffs[int(0.025 * resamples)]
    hi = diffs[min(resamples - 1, int(0.975 * resamples))]
    return [round(lo, 3), round(hi, 3)]


def summarize_experiment(
    *,
    experiment_id: str,
    salt: str,
    telemetry_events: list[dict[str, Any]],
    transcript_summaries: list[dict[str, Any]],
    safety_breach_sessions: set[str] | None = None,
    min_sessions_per_arm: int = 15,
) -> dict[str, Any]:
    """Join telemetry & transcript summaries at the session unit with resume dedup."""
    breaches = set(safety_breach_sessions or set())

    # Aggregate server telemetry per opaque session_id (handles reconnects cleanly).
    tel_by_session: dict[str, dict[str, Any]] = defaultdict(
        lambda: {"calls": 0, "errors": 0, "response_bytes": 0, "elapsed_ms": 0.0, "arms_seen": set()}
    )
    for ev in telemetry_events:
        sid = ev.get("session_id")
        if not isinstance(sid, str) or not sid:
            continue
        agg = tel_by_session[sid]
        agg["calls"] += 1
        if ev.get("is_error"):
            agg["errors"] += 1
        agg["response_bytes"] += int(ev.get("response_bytes", 0))
        agg["elapsed_ms"] += float(ev.get("elapsed_ms", 0.0))
        if isinstance(ev.get("arm"), str):
            agg["arms_seen"].add(ev["arm"])

    # Deduplicate resumed transcripts into one session cluster per session_id.
    tr_by_session: dict[str, dict[str, Any]] = defaultdict(
        lambda: {
            "chunks": 0,
            "resumed_chunks": 0,
            "model_turns": 0,
            "total_tokens": 0,
            "tool_errors": 0,
        }
    )
    for tr in transcript_summaries:
        sid = tr.get("session_id")
        if not isinstance(sid, str) or not sid:
            continue
        agg = tr_by_session[sid]
        agg["chunks"] += 1
        if tr.get("resumed"):
            agg["resumed_chunks"] += 1
        agg["model_turns"] += int(tr.get("model_turns", 0))
        agg["total_tokens"] += int(tr.get("total_tokens", 0))
        agg["tool_errors"] += int(tr.get("tool_errors", 0))

    tel_ids = set(tel_by_session)
    tr_ids = set(tr_by_session)
    joined_ids = sorted(tel_ids & tr_ids)
    telemetry_only = sorted(tel_ids - tr_ids)
    transcript_only = sorted(tr_ids - tel_ids)

    arm_drift_sessions: list[str] = []
    candidate_breaches: list[str] = []
    clusters_by_arm: dict[str, list[dict[str, Any]]] = {"baseline": [], "candidate": []}

    for sid in joined_ids:
        assigned_arm = assign_session(experiment_id=experiment_id, session_id=sid, salt=salt)
        seen_arms = tel_by_session[sid]["arms_seen"]
        if len(seen_arms) > 1 or (seen_arms and assigned_arm not in seen_arms):
            arm_drift_sessions.append(sid)
        if sid in breaches and assigned_arm == "candidate":
            candidate_breaches.append(sid)

        t_tel = tel_by_session[sid]
        t_tr = tr_by_session[sid]
        clusters_by_arm[assigned_arm].append(
            {
                "session_id": sid,
                "calls": t_tel["calls"],
                "errors": t_tel["errors"],
                "response_bytes": t_tel["response_bytes"],
                "elapsed_ms": round(t_tel["elapsed_ms"], 3),
                "model_turns": t_tr["model_turns"],
                "total_tokens": t_tr["total_tokens"],
                "resumed_deduped": max(0, t_tr["chunks"] - 1),
                # Proxy metric reported separately from verified task grading.
                "error_free_session_proxy": t_tel["errors"] == 0 and t_tr["tool_errors"] == 0,
            }
        )

    arm_stats: dict[str, Any] = {}
    for arm, rows in clusters_by_arm.items():
        if not rows:
            arm_stats[arm] = {"sessions": 0}
            continue
        arm_stats[arm] = {
            "sessions": len(rows),
            "resumed_chunks_deduped": sum(r["resumed_deduped"] for r in rows),
            "median_total_tokens": statistics.median(r["total_tokens"] for r in rows),
            "median_model_turns": statistics.median(r["model_turns"] for r in rows),
            "median_mcp_calls": statistics.median(r["calls"] for r in rows),
            "error_free_proxy_rate": round(
                sum(1 for r in rows if r["error_free_session_proxy"]) / len(rows), 4
            ),
        }

    token_diff_ci = bootstrap_mean_diff_ci(
        [float(r["total_tokens"]) for r in clusters_by_arm["baseline"]],
        [float(r["total_tokens"]) for r in clusters_by_arm["candidate"]],
    )

    if candidate_breaches:
        status = HALT_SAFETY
    elif (
        len(clusters_by_arm["baseline"]) < min_sessions_per_arm
        or len(clusters_by_arm["candidate"]) < min_sessions_per_arm
        or arm_drift_sessions
    ):
        status = DIAGNOSTIC
    else:
        status = READY

    return {
        "schema": "blitz_insitu_ab_report_v1",
        "experiment_id": experiment_id,
        "status": status,
        "safety": {
            "candidate_breach_count": len(candidate_breaches),
            "arm_drift_count": len(arm_drift_sessions),
        },
        "coverage_gaps": {
            "joined_sessions": len(joined_ids),
            "telemetry_only_sessions": len(telemetry_only),
            "transcript_only_sessions": len(transcript_only),
        },
        "arms": arm_stats,
        "cluster_token_diff_ci_95": token_diff_ci,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    a = sub.add_parser("assign", help="Deterministically assign a session ID to an A/B arm")
    a.add_argument("--experiment-id", required=True)
    a.add_argument("--salt", required=True)
    a.add_argument("--session-id", required=True)
    a.add_argument("--candidate-share", type=float, default=0.5)

    r = sub.add_parser("report", help="Summarize joined server telemetry and transcript summaries")
    r.add_argument("--experiment-id", required=True)
    r.add_argument("--salt", required=True)
    r.add_argument("--telemetry", type=Path, required=True)
    r.add_argument("--transcripts", type=Path, required=True)
    r.add_argument("--min-sessions-per-arm", type=int, default=15)

    args = parser.parse_args(argv)
    if args.command == "assign":
        arm = assign_session(
            experiment_id=args.experiment_id,
            session_id=args.session_id,
            salt=args.salt,
            candidate_share=args.candidate_share,
        )
        print(json.dumps({"experiment_id": args.experiment_id, "session_id": args.session_id, "arm": arm}))
        return 0

    telemetry = [
        json.loads(line)
        for line in args.telemetry.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    transcripts = [
        json.loads(line)
        for line in args.transcripts.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    report = summarize_experiment(
        experiment_id=args.experiment_id,
        salt=args.salt,
        telemetry_events=telemetry,
        transcript_summaries=transcripts,
        min_sessions_per_arm=args.min_sessions_per_arm,
    )
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
