#!/usr/bin/env python3
"""Phase 3 tests: secret-injection zero-leakage, live wrap, parsers, in-situ A/B, scaffolding."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import blitz_observe  # noqa: E402
import insitu_ab  # noqa: E402
import parse_transcripts  # noqa: E402
import scaffold_case  # noqa: E402

INJECTED_SECRETS = [
    "AKIA1234567890ABCDEF",
    "ghp_abcdefghijklmnopqrstuvwxyz123456",
    "sk-secret-token-value-999999999999999999",
    "Bearer super-secret-jwt-payload",
    "PRIVATE_TENANT_QUERY_XYZ",
    "/home/alice/.ssh/id_ed25519",
]


class TestPhase3ObservationAndAB(unittest.TestCase):
    def test_blitz_observe_secret_injection_zero_leakage(self) -> None:
        approved_tools = set(blitz_observe.DEFAULT_APPROVED_TOOLS) | {"fixture_list"}
        approved_topics = {"orders"}

        # 1. Unknown tool name carrying a secret, secret arguments, secret error hint.
        rec1 = blitz_observe.build_telemetry_record(
            session_id=blitz_observe.opaque_session_id("raw-secret-user-AKIA1234567890ABCDEF"),
            arm="candidate",
            req_msg={
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": f"thirdparty_{INJECTED_SECRETS[0]}",
                    "arguments": {"token": INJECTED_SECRETS[1], "path": INJECTED_SECRETS[5]},
                },
            },
            resp_msg={
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "isError": True,
                    "structuredContent": {
                        "error": {
                            "code": f"custom_err_{INJECTED_SECRETS[2]}",
                            "hint": f"Failed with {INJECTED_SECRETS[3]}",
                        }
                    },
                },
            },
            request_bytes=120,
            response_bytes=220,
            elapsed_ms=4.2,
            approved_tools=approved_tools,
            approved_topics=approved_topics,
        )
        self.assertEqual(rec1["tool_bucket"], "unlisted_tool")
        self.assertEqual(rec1["error_code"], "other_error")
        blob1 = json.dumps(rec1)
        for secret in INJECTED_SECRETS:
            self.assertNotIn(secret, blob1)

        # 2. Preview search:<SECRET> and unapproved help selector drop literal text.
        rec2 = blitz_observe.build_telemetry_record(
            session_id="sess_0123456789abcdef",
            arm="baseline",
            req_msg={
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "read",
                    "arguments": {"help": f"search:{INJECTED_SECRETS[4]}"},
                },
            },
            resp_msg={"jsonrpc": "2.0", "id": 2, "result": {"isError": False}},
            request_bytes=64,
            response_bytes=128,
            elapsed_ms=1.5,
            approved_tools=approved_tools,
            approved_topics=approved_topics,
        )
        self.assertEqual(rec2["help_bucket"], "search")
        self.assertNotIn(INJECTED_SECRETS[4], json.dumps(rec2))

        rec3 = blitz_observe.build_telemetry_record(
            session_id="sess_0123456789abcdef",
            arm="baseline",
            req_msg={
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "read",
                    "arguments": {"help": f"secret_topic_{INJECTED_SECRETS[4]}"},
                },
            },
            resp_msg={
                "jsonrpc": "2.0",
                "id": 3,
                "result": {
                    "isError": True,
                    "structuredContent": {"error": {"code": "invalid_help", "hint": INJECTED_SECRETS[3]}},
                },
            },
            request_bytes=64,
            response_bytes=128,
            elapsed_ms=1.2,
            approved_tools=approved_tools,
            approved_topics=approved_topics,
        )
        self.assertEqual(rec3["help_bucket"], "unlisted_selector")
        self.assertEqual(rec3["error_code"], "invalid_help")
        self.assertNotIn(INJECTED_SECRETS[3], json.dumps(rec3))
        self.assertNotIn(INJECTED_SECRETS[4], json.dumps(rec3))

        # 3. Exporter I/O failure is non-fatal (returns False without raising).
        self.assertFalse(blitz_observe.append_telemetry(Path("/dev/null/cannot-write/tel.jsonl"), rec3))

    def test_transcript_parsers_zero_leakage_all_three_clients(self) -> None:
        codex_events = [
            {"type": "thread.started", "thread_id": f"raw-{INJECTED_SECRETS[0]}"},
            {
                "type": "item.completed",
                "item": {
                    "type": "mcp_tool_call",
                    "tool": "read",
                    "arguments": {"program": INJECTED_SECRETS[1]},
                    "output": INJECTED_SECRETS[2],
                },
            },
            {
                "type": "item.completed",
                "item": {
                    "type": "mcp_tool_call",
                    "tool": f"secret_tool_{INJECTED_SECRETS[4]}",
                    "status": "failed",
                },
            },
            {
                "type": "turn.completed",
                "usage": {"input_tokens": 1200, "cached_input_tokens": 800, "output_tokens": 150},
            },
        ]
        claude_events = [
            {
                "type": "assistant",
                "sessionId": f"claude-{INJECTED_SECRETS[0]}",
                "message": {
                    "usage": {"input_tokens": 1500, "cache_read_input_tokens": 900, "output_tokens": 200},
                    "content": [
                        {"type": "text", "text": INJECTED_SECRETS[3]},
                        {"type": "tool_use", "name": "fixture_list", "input": {"k": INJECTED_SECRETS[5]}},
                        {"type": "tool_use", "name": f"bad_{INJECTED_SECRETS[4]}", "input": {}},
                    ],
                },
            },
            {
                "type": "user",
                "message": {"content": [{"type": "tool_result", "is_error": True, "content": INJECTED_SECRETS[2]}]},
            },
        ]
        agy_events = [
            {"kind": "mcp_call", "conversation_id": f"agy-{INJECTED_SECRETS[0]}", "tool": "execute", "args": INJECTED_SECRETS[1]},
            {"kind": "mcp_call", "tool": f"evil_{INJECTED_SECRETS[4]}", "is_error": True},
            {"kind": "turn_end", "usage": {"input_tokens": 900, "cached_tokens": 400, "output_tokens": 100}},
        ]

        for client, events in (("codex", codex_events), ("claude", claude_events), ("antigravity", agy_events)):
            summary = parse_transcripts.parse_events(events, client=client, approved_tools={"fixture_list"})
            blob = json.dumps(summary)
            for secret in INJECTED_SECRETS:
                self.assertNotIn(secret, blob, f"{client} leaked secret {secret}")
            self.assertEqual(summary["model_turns"], 1)
            self.assertEqual(summary["tool_errors"], 1)
            self.assertEqual(summary["tool_calls"].get("unlisted_tool"), 1)

    def test_live_stdio_wrap_direct_only_server(self) -> None:
        target = os.environ.get("CARGO_TARGET_DIR")
        binary = (Path(target) if target else ROOT / "target") / "debug" / "blitz-filesystem-bench"
        if not binary.is_file():
            if os.environ.get("BLITZ_REQUIRE_LIVE_TESTS") == "1":
                self.fail(f"BLITZ_REQUIRE_LIVE_TESTS=1 but bench binary missing at {binary}")
            self.skipTest(f"bench binary not built yet at {binary}")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            snap = root / "snap.json"
            snap.write_text(json.dumps({"/fixture/a.md": "hello"}), encoding="utf-8")
            tel = root / "telemetry.jsonl"
            with subprocess.Popen(
                [
                    sys.executable,
                    str(ROOT / "tools" / "blitz_observe.py"),
                    "wrap",
                    "--output",
                    str(tel),
                    "--arm",
                    "direct-only",
                    "--approved-tools",
                    "fixture_list,fixture_read",
                    "--",
                    str(binary),
                    "--direct-only",
                    str(snap),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            ) as proc:
                assert proc.stdin is not None and proc.stdout is not None
                reqs = [
                    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}},
                    {"jsonrpc": "2.0", "method": "notifications/initialized"},
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "fixture_list", "arguments": {}}},
                    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": f"secret_{INJECTED_SECRETS[0]}", "arguments": {}}},
                ]
                replies = []
                for r in reqs:
                    proc.stdin.write(json.dumps(r) + "\n")
                    proc.stdin.flush()
                    if "id" in r:
                        replies.append(json.loads(proc.stdout.readline()))
                proc.stdin.close()
                proc.wait(timeout=5)
                self.assertEqual(len(replies), 3)
            records = [json.loads(line) for line in tel.read_text(encoding="utf-8").splitlines() if line.strip()]
            self.assertEqual(len(records), 3)
            self.assertEqual(records[1]["tool_bucket"], "fixture_list")
            self.assertFalse(records[1]["is_error"])
            self.assertEqual(records[2]["tool_bucket"], "unlisted_tool")
            self.assertTrue(records[2]["is_error"])
            for secret in INJECTED_SECRETS:
                self.assertNotIn(secret, tel.read_text(encoding="utf-8"))

    def test_insitu_ab_assignment_resume_dedup_coverage_and_safety_halt(self) -> None:
        # 1. Local opaque_session_id always hashes even inputs prefixed with sess_.
        derived = blitz_observe.opaque_session_id("sess_RAW_SECRET_USER")
        self.assertTrue(derived.startswith("sess_"))
        self.assertNotIn("RAW_SECRET", derived)

        # 2. Malformed unhashable data.code never crashes classify_error_code.
        self.assertEqual(
            blitz_observe.classify_error_code({"error": {"code": -32602, "data": {"code": ["bad"]}}}),
            "rpc_invalid_params",
        )

        # 3. Retention pruning touches ONLY files explicitly registered as owned by blitz_observe.
        with tempfile.TemporaryDirectory() as tmp:
            p_owned = Path(tmp) / "telemetry-owned.jsonl"
            p_unregistered_lookalike = Path(tmp) / "blitz-observe-unrelated.jsonl"
            p_client = Path(tmp) / "client-transcript.jsonl"
            blitz_observe.append_telemetry(p_owned, {"schema": "blitz_observe_v1"})
            p_unregistered_lookalike.write_text("{}\n", encoding="utf-8")
            p_client.write_text("{}\n", encoding="utf-8")
            os.utime(p_owned, (1, 1))
            os.utime(p_unregistered_lookalike, (1, 1))
            os.utime(p_client, (1, 1))
            removed = parse_transcripts.prune_local_logs(Path(tmp), max_age_days=1.0)
            self.assertEqual(removed, 1)
            self.assertFalse(p_owned.exists())
            self.assertTrue(p_unregistered_lookalike.exists())
            self.assertTrue(p_client.exists())

        # 4. Persisted enrollment with shared HMAC IDs & custom share stays consistent across reconnects & reporting.
        with tempfile.TemporaryDirectory() as tmp:
            enroll_file = Path(tmp) / "enrollment.jsonl"
            enrollments = []
            telemetry = []
            transcripts = []
            for i in range(40):
                raw_seed = f"raw-user-session-secret-{i:04d}"
                rec = insitu_ab.enroll_session(
                    enrollment_path=enroll_file,
                    experiment_id="exp-1",
                    session_id=raw_seed,
                    salt="s1",
                    candidate_share=0.35,
                )
                # Enrollment derives identical HMAC ID as observer/parser and NEVER persists raw seed.
                opaque_sid = blitz_observe.opaque_session_id(raw_seed)
                self.assertEqual(rec["session_id"], opaque_sid)
                self.assertNotIn("raw-user-session-secret", enroll_file.read_text(encoding="utf-8"))
                # Re-enrolling same session returns identical arm even if caller changes share.
                rec2 = insitu_ab.enroll_session(
                    enrollment_path=enroll_file,
                    experiment_id="exp-1",
                    session_id=raw_seed,
                    salt="s1",
                    candidate_share=0.80,
                )
                self.assertEqual(rec["arm"], rec2["arm"])
                enrollments.append(rec)
                arm = rec["arm"]
                telemetry.append({"session_id": opaque_sid, "arm": arm, "is_error": False, "response_bytes": 400, "elapsed_ms": 12.0})
                toks = 6000 if arm == "candidate" else 9000
                transcripts.append({"session_id": opaque_sid, "resumed": False, "model_turns": 3, "total_tokens": toks, "tool_errors": 0})
                if i % 4 == 0:
                    # Cumulative resumed snapshot replaces earlier snapshot instead of double-counting!
                    transcripts.append({"session_id": opaque_sid, "resumed": True, "model_turns": 4, "total_tokens": toks + 500, "tool_errors": 0})

            rep = insitu_ab.summarize_experiment(
                experiment_id="exp-1",
                salt="s1",
                telemetry_events=telemetry,
                transcript_summaries=transcripts,
                enrollment_records=enrollments,
                min_sessions_per_arm=10,
                min_coverage_rate=0.90,
            )
            self.assertEqual(rep["status"], insitu_ab.READY)
            self.assertEqual(rep["coverage_gaps"]["joined_sessions"], 40)
            total_deduped = (
                rep["arms"]["baseline"]["resumed_snapshots_deduped"]
                + rep["arms"]["candidate"]["resumed_snapshots_deduped"]
            )
            self.assertEqual(total_deduped, 10)
            self.assertLess(rep["cluster_token_diff_ci_95"][1], 0.0)

            # 4b. Without authoritative enrollment records, status MUST NOT be READY.
            no_enroll = insitu_ab.summarize_experiment(
                experiment_id="exp-1",
                salt="s1",
                telemetry_events=telemetry,
                transcript_summaries=transcripts,
                enrollment_records=[],
                min_sessions_per_arm=10,
            )
            self.assertEqual(no_enroll["status"], insitu_ab.DIAGNOSTIC)
            self.assertFalse(no_enroll["coverage_gaps"]["authoritative_enrollment"])

            # 4c. Conflicting enrollment records for one session block READY.
            conflicting = list(enrollments) + [
                {
                    "schema": "blitz_ab_enrollment_v1",
                    "experiment_id": "exp-1",
                    "session_id": enrollments[0]["session_id"],
                    "arm": "baseline" if enrollments[0]["arm"] == "candidate" else "candidate",
                }
            ]
            rep_conflict = insitu_ab.summarize_experiment(
                experiment_id="exp-1",
                salt="s1",
                telemetry_events=telemetry,
                transcript_summaries=transcripts,
                enrollment_records=conflicting,
                min_sessions_per_arm=10,
            )
            self.assertEqual(rep_conflict["status"], insitu_ab.DIAGNOSTIC)
            self.assertGreaterEqual(rep_conflict["safety"]["enrollment_conflict_count"], 1)

            # 4d. Enrollment records missing valid schema cannot produce READY.
            schemaless = [
                {"experiment_id": "exp-1", "session_id": r["session_id"], "arm": r["arm"]}
                for r in enrollments
            ]
            rep_schemaless = insitu_ab.summarize_experiment(
                experiment_id="exp-1",
                salt="s1",
                telemetry_events=telemetry,
                transcript_summaries=transcripts,
                enrollment_records=schemaless,
                min_sessions_per_arm=10,
            )
            self.assertEqual(rep_schemaless["status"], insitu_ab.DIAGNOSTIC)

            # 5. Confirmed safety breach halts EVEN with malformed metrics / missing transcripts!
            halted_unjoined = insitu_ab.summarize_experiment(
                experiment_id="exp-1",
                salt="s1",
                telemetry_events=[{"session_id": "x", "response_bytes": None, "elapsed_ms": None}],
                transcript_summaries=[{"session_id": "x", "model_turns": "bad"}],
                enrollment_records=enrollments,
                safety_breaches=[{"session_id": "sess_missing_transcript", "arm": "baseline", "confirmed": True}],
                min_sessions_per_arm=10,
            )
            self.assertEqual(halted_unjoined["status"], insitu_ab.HALT_SAFETY)
            self.assertIn("baseline", halted_unjoined["safety"]["breach_arms"])

            # 6. CLI report halts on confirmed breach even when telemetry/transcript JSONL is truncated,
            #    and fails closed as `inconclusive_safety_check` when explicit --breaches is unreadable.
            tel_bad = Path(tmp) / "tel-bad.jsonl"
            tr_bad = Path(tmp) / "tr-bad.jsonl"
            breach_ok = Path(tmp) / "breaches.jsonl"
            tel_bad.write_text("{truncated json\n", encoding="utf-8")
            tr_bad.write_text("{\"session_id\":\"x\",\"total_tokens\":null\n", encoding="utf-8")
            breach_ok.write_text(
                json.dumps({"session_id": "sess_b", "arm": "baseline", "confirmed": True}) + "\n",
                encoding="utf-8",
            )
            res_halt = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools" / "insitu_ab.py"),
                    "report",
                    "--experiment-id",
                    "exp-1",
                    "--salt",
                    "s1",
                    "--telemetry",
                    str(tel_bad),
                    "--transcripts",
                    str(tr_bad),
                    "--breaches",
                    str(breach_ok),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(json.loads(res_halt.stdout)["status"], insitu_ab.HALT_SAFETY)

            res_unreadable = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools" / "insitu_ab.py"),
                    "report",
                    "--experiment-id",
                    "exp-1",
                    "--salt",
                    "s1",
                    "--telemetry",
                    str(tel_bad),
                    "--transcripts",
                    str(tr_bad),
                    "--breaches",
                    str(Path(tmp) / "does-not-exist.jsonl"),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(json.loads(res_unreadable.stdout)["status"], insitu_ab.INCONCLUSIVE_SAFETY)

        # 7. Bounded chunk streaming forwards oversized lines without buffering unbounded memory.
        import io
        big_line = (b"a" * 2048) + b"\n"
        small_line = b'{"jsonrpc":"2.0","id":1}\n'
        src = io.BytesIO(big_line + small_line)
        dst = io.BytesIO()
        seen: list[tuple[bytes | None, int, bool]] = []
        blitz_observe._stream_lines_bounded(
            src,
            dst,
            lambda raw, n, over: seen.append((raw, n, over)),
            max_classify_bytes=256,
        )
        self.assertEqual(dst.getvalue(), big_line + small_line)
        self.assertEqual(len(seen), 2)
        self.assertTrue(seen[0][2])
        self.assertIsNone(seen[0][0])
        self.assertFalse(seen[1][2])
        self.assertEqual(seen[1][0], small_line)

    def test_scaffold_case_generates_valid_synthetic_case(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = scaffold_case.scaffold(
                datasets_dir=Path(tmp),
                case_id="fs-dev-99",
                family="synthetic-health-audit",
                split="dev",
                description="Synthetic test case.",
            )
            doc = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(doc["provenance"], "synthetic")
            self.assertEqual(doc["split"], "dev")
            self.assertEqual(doc["family"], "synthetic-health-audit")


if __name__ == "__main__":
    unittest.main()
