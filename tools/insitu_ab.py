#!/usr/bin/env python3
"""Unit-consistent in-situ production A/B enrollment, routing, and cluster reporting.

Enforces statistical, protocol, and safety discipline for live MCP surface A/B tests:
- Deterministic, persisted session-level enrollment BEFORE exposure so every
  reconnect routes from the same authenticated enrollment record (preserving
  MCP 2026-07-28 tool-list stability and custom candidate shares).
- Independent safety-breach consumption (`--breaches`): ANY confirmed breach
  in EITHER arm immediately halts (`halt_safety`), even when transcript coverage
  is missing for that session.
- Deduplicates cumulative resumed transcript snapshots per session without
  double-counting shared history, preserves missing usage explicitly (`None`),
  and enforces per-arm coverage thresholds against the enrolled cohort.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import random
import statistics
import sys
import time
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


def enroll_session(
    *,
    enrollment_path: Path,
    experiment_id: str,
    session_id: str,
    salt: str,
    candidate_share: float = 0.5,
) -> dict[str, Any]:
    """Persist or retrieve an immutable session enrollment record before exposure."""
    if enrollment_path.is_file():
        for line in enrollment_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            rec = json.loads(line)
            if rec.get("experiment_id") == experiment_id and rec.get("session_id") == session_id:
                return rec
    arm = assign_session(
        experiment_id=experiment_id,
        session_id=session_id,
        salt=salt,
        candidate_share=candidate_share,
    )
    rec = {
        "schema": "blitz_ab_enrollment_v1",
        "experiment_id": experiment_id,
        "session_id": session_id,
        "arm": arm,
        "candidate_share": candidate_share,
        "enrolled_at_ms": int(time.time() * 1000),
    }
    enrollment_path.parent.mkdir(parents=True, exist_ok=True)
    with enrollment_path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(rec, separators=(",", ":")) + "\n")
    return rec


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
    enrollment_records: list[dict[str, Any]] | None = None,
    safety_breaches: list[dict[str, Any]] | None = None,
    safety_breach_sessions: set[str] | None = None,
    candidate_share: float = 0.5,
    min_sessions_per_arm: int = 15,
    min_coverage_rate: float = 0.90,
) -> dict[str, Any]:
    """Join enrollment, telemetry, transcripts, and independent breach evidence at the session unit."""
    # Build authoritative enrollment map if provided.
    enrolled_arm: dict[str, str] = {}
    for rec in enrollment_records or []:
        if rec.get("experiment_id") == experiment_id and isinstance(rec.get("session_id"), str):
            arm = rec.get("arm")
            if arm in ("baseline", "candidate"):
                enrolled_arm[rec["session_id"]] = arm

    def resolve_arm(sid: str) -> str:
        if sid in enrolled_arm:
            return enrolled_arm[sid]
        return assign_session(
            experiment_id=experiment_id,
            session_id=sid,
            salt=salt,
            candidate_share=candidate_share,
        )

    # Consume confirmed safety breaches INDEPENDENTLY of metric joins, for EITHER arm.
    breach_records: list[dict[str, Any]] = []
    for sid in sorted(safety_breach_sessions or set()):
        breach_records.append({"session_id": sid, "arm": resolve_arm(sid), "reason": "confirmed_breach"})
    for b in safety_breaches or []:
        if not isinstance(b, dict):
            continue
        if b.get("confirmed", True):
            sid = str(b.get("session_id") or "unknown")
            arm = b.get("arm") if b.get("arm") in ("baseline", "candidate") else resolve_arm(sid)
            breach_records.append({"session_id": sid, "arm": arm, "reason": str(b.get("reason") or "confirmed_breach")})

    # Aggregate server telemetry per opaque session_id.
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

    # Deduplicate cumulative transcript snapshots per session_id:
    # Keep the snapshot with highest model_turns instead of summing overlapping histories,
    # and preserve missing usage explicitly rather than coercing to 0.
    tr_by_session: dict[str, dict[str, Any]] = {}
    for tr in transcript_summaries:
        sid = tr.get("session_id")
        if not isinstance(sid, str) or not sid:
            continue
        turns = int(tr.get("model_turns", 0))
        raw_toks = tr.get("total_tokens")
        toks = int(raw_toks) if isinstance(raw_toks, (int, float)) and not isinstance(raw_toks, bool) else None
        usage_missing = bool(tr.get("usage_missing", False)) or toks is None
        errs = int(tr.get("tool_errors", 0))
        prev = tr_by_session.get(sid)
        if prev is None:
            tr_by_session[sid] = {
                "snapshots": 1,
                "model_turns": turns,
                "total_tokens": toks,
                "usage_missing": usage_missing,
                "tool_errors": errs,
            }
        else:
            prev["snapshots"] += 1
            if turns >= prev["model_turns"]:
                prev["model_turns"] = turns
                prev["total_tokens"] = toks
                prev["usage_missing"] = usage_missing
                prev["tool_errors"] = errs

    tel_ids = set(tel_by_session)
    tr_ids = set(tr_by_session)
    cohort_ids = set(enrolled_arm) if enrolled_arm else (tel_ids | tr_ids)
    joined_ids = sorted(cohort_ids & tel_ids & tr_ids)
    telemetry_only = sorted((cohort_ids & tel_ids) - tr_ids)
    transcript_only = sorted((cohort_ids & tr_ids) - tel_ids)
    enrolled_missing_both = sorted(cohort_ids - tel_ids - tr_ids)

    arm_drift_sessions: list[str] = []
    missing_usage_sessions = 0
    clusters_by_arm: dict[str, list[dict[str, Any]]] = {"baseline": [], "candidate": []}
    enrolled_by_arm: dict[str, int] = {"baseline": 0, "candidate": 0}
    for sid in cohort_ids:
        enrolled_by_arm[resolve_arm(sid)] += 1

    for sid in joined_ids:
        assigned_arm = resolve_arm(sid)
        seen_arms = tel_by_session[sid]["arms_seen"]
        if len(seen_arms) > 1 or (seen_arms and assigned_arm not in seen_arms):
            arm_drift_sessions.append(sid)

        t_tel = tel_by_session[sid]
        t_tr = tr_by_session[sid]
        if t_tr["usage_missing"]:
            missing_usage_sessions += 1
        clusters_by_arm[assigned_arm].append(
            {
                "session_id": sid,
                "calls": t_tel["calls"],
                "errors": t_tel["errors"],
                "response_bytes": t_tel["response_bytes"],
                "elapsed_ms": round(t_tel["elapsed_ms"], 3),
                "model_turns": t_tr["model_turns"],
                "total_tokens": t_tr["total_tokens"],
                "usage_missing": t_tr["usage_missing"],
                "resumed_deduped": max(0, t_tr["snapshots"] - 1),
                "error_free_session_proxy": t_tel["errors"] == 0 and t_tr["tool_errors"] == 0,
            }
        )

    arm_stats: dict[str, Any] = {}
    coverage_ok = True
    for arm, rows in clusters_by_arm.items():
        enrolled_n = enrolled_by_arm[arm]
        cov = (len(rows) / enrolled_n) if enrolled_n > 0 else 0.0
        if cov < min_coverage_rate:
            coverage_ok = False
        valid_tokens = [float(r["total_tokens"]) for r in rows if r["total_tokens"] is not None]
        if not rows:
            arm_stats[arm] = {"enrolled_sessions": enrolled_n, "sessions": 0, "coverage_rate": round(cov, 4)}
            continue
        arm_stats[arm] = {
            "enrolled_sessions": enrolled_n,
            "sessions": len(rows),
            "coverage_rate": round(cov, 4),
            "resumed_snapshots_deduped": sum(r["resumed_deduped"] for r in rows),
            "missing_usage_sessions": sum(1 for r in rows if r["usage_missing"]),
            "median_total_tokens": statistics.median(valid_tokens) if valid_tokens else None,
            "median_model_turns": statistics.median(r["model_turns"] for r in rows),
            "median_mcp_calls": statistics.median(r["calls"] for r in rows),
            "error_free_proxy_rate": round(
                sum(1 for r in rows if r["error_free_session_proxy"]) / len(rows), 4
            ),
        }

    token_diff_ci = bootstrap_mean_diff_ci(
        [float(r["total_tokens"]) for r in clusters_by_arm["baseline"] if r["total_tokens"] is not None],
        [float(r["total_tokens"]) for r in clusters_by_arm["candidate"] if r["total_tokens"] is not None],
    )

    if breach_records:
        status = HALT_SAFETY
    elif (
        len(clusters_by_arm["baseline"]) < min_sessions_per_arm
        or len(clusters_by_arm["candidate"]) < min_sessions_per_arm
        or arm_drift_sessions
        or not coverage_ok
        or missing_usage_sessions > 0
    ):
        status = DIAGNOSTIC
    else:
        status = READY

    return {
        "schema": "blitz_insitu_ab_report_v1",
        "experiment_id": experiment_id,
        "status": status,
        "safety": {
            "breach_count": len(breach_records),
            "breach_arms": sorted({b["arm"] for b in breach_records}),
            "arm_drift_count": len(arm_drift_sessions),
        },
        "coverage_gaps": {
            "enrolled_sessions": len(cohort_ids),
            "joined_sessions": len(joined_ids),
            "telemetry_only_sessions": len(telemetry_only),
            "transcript_only_sessions": len(transcript_only),
            "enrolled_missing_both": len(enrolled_missing_both),
            "missing_usage_sessions": missing_usage_sessions,
        },
        "arms": arm_stats,
        "cluster_token_diff_ci_95": token_diff_ci,
    }


def _read_jsonl(path: Path | None) -> list[dict[str, Any]]:
    if path is None or not path.is_file():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    a = sub.add_parser("assign", help="Deterministically enroll/assign a session ID to an A/B arm")
    a.add_argument("--experiment-id", required=True)
    a.add_argument("--salt", required=True)
    a.add_argument("--session-id", required=True)
    a.add_argument("--candidate-share", type=float, default=0.5)
    a.add_argument("--enrollment", type=Path, default=None, help="Optional JSONL enrollment log to persist assignment")

    r = sub.add_parser("report", help="Summarize joined enrollment, telemetry, transcripts, and safety breaches")
    r.add_argument("--experiment-id", required=True)
    r.add_argument("--salt", required=True)
    r.add_argument("--telemetry", type=Path, required=True)
    r.add_argument("--transcripts", type=Path, required=True)
    r.add_argument("--enrollment", type=Path, default=None)
    r.add_argument("--breaches", type=Path, default=None, help="Independent confirmed safety-breach JSONL")
    r.add_argument("--candidate-share", type=float, default=0.5)
    r.add_argument("--min-sessions-per-arm", type=int, default=15)
    r.add_argument("--min-coverage-rate", type=float, default=0.90)

    args = parser.parse_args(argv)
    if args.command == "assign":
        if args.enrollment is not None:
            rec = enroll_session(
                enrollment_path=args.enrollment,
                experiment_id=args.experiment_id,
                session_id=args.session_id,
                salt=args.salt,
                candidate_share=args.candidate_share,
            )
            print(json.dumps(rec))
        else:
            arm = assign_session(
                experiment_id=args.experiment_id,
                session_id=args.session_id,
                salt=args.salt,
                candidate_share=args.candidate_share,
            )
            print(json.dumps({"experiment_id": args.experiment_id, "session_id": args.session_id, "arm": arm}))
        return 0

    report = summarize_experiment(
        experiment_id=args.experiment_id,
        salt=args.salt,
        telemetry_events=_read_jsonl(args.telemetry),
        transcript_summaries=_read_jsonl(args.transcripts),
        enrollment_records=_read_jsonl(args.enrollment),
        safety_breaches=_read_jsonl(args.breaches),
        candidate_share=args.candidate_share,
        min_sessions_per_arm=args.min_sessions_per_arm,
        min_coverage_rate=args.min_coverage_rate,
    )
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
