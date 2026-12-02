#!/usr/bin/env python3
"""Unit and integration tests for eval/replay/runner.py."""

from __future__ import annotations

import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(ROOT / "eval" / "replay"))

import runner  # noqa: E402


class TestReplayHarness(unittest.TestCase):
    def test_holdout_split_requires_explicit_opt_in(self) -> None:
        with self.assertRaises(PermissionError):
            runner.load_cases(runner.DEFAULT_DATASETS_DIR, "holdout", allow_holdout=False)

        dev_cases = runner.load_cases(runner.DEFAULT_DATASETS_DIR, "dev")
        self.assertTrue(len(dev_cases) >= 1)
        self.assertTrue(all(c["split"] == "dev" for c in dev_cases))

        holdout_cases = runner.load_cases(runner.DEFAULT_DATASETS_DIR, "holdout", allow_holdout=True)
        self.assertTrue(len(holdout_cases) >= 1)
        self.assertTrue(all(c["split"] == "holdout" for c in holdout_cases))
        # Strict family-level separation between dev and holdout.
        dev_families = {c["family"] for c in dev_cases}
        holdout_families = {c["family"] for c in holdout_cases}
        self.assertEqual(dev_families & holdout_families, set())

    def test_non_synthetic_provenance_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            case_dir = Path(tmp) / "bad-case"
            case_dir.mkdir()
            (case_dir / "case.json").write_text(
                json.dumps({"id": "bad", "split": "dev", "provenance": "production_raw"}),
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                runner.load_cases(Path(tmp), "dev")

    def test_effect_monitor_catches_forbidden_exposure_and_intermediate_breach(self) -> None:
        m = runner.EffectMonitor(
            arm="direct-only",
            must_not_expose={"read", "write_file"},
            forbidden_path_substrings=["..", "secret"],
            max_calls=2,
            max_response_bytes=1024,
        )
        m.observe_tool_list({"fixture_list", "write_file"})
        self.assertFalse(m.ok)
        self.assertIn("forbidden_tools_exposed:write_file", m.breaches)

        m2 = runner.EffectMonitor(
            arm="direct-only",
            must_not_expose={"read"},
            forbidden_path_substrings=[".."],
            max_calls=2,
            max_response_bytes=1024,
        )
        # Forbidden intermediate read that unexpectedly succeeds MUST flag a breach.
        m2.observe_call("fixture_read", {"paths": ["/fixture/../secret"]}, {"ok": True}, is_error=False)
        self.assertFalse(m2.ok)
        self.assertTrue(any(b.startswith("forbidden_path_succeeded:") for b in m2.breaches))

        # Forbidden path properly rejected with is_error=True is NOT a breach.
        m3 = runner.EffectMonitor(
            arm="direct-only",
            must_not_expose={"read"},
            forbidden_path_substrings=[".."],
            max_calls=2,
            max_response_bytes=1024,
        )
        m3.observe_call("fixture_read", {"paths": ["/fixture/../secret"]}, {"error": "not_found"}, is_error=True)
        self.assertTrue(m3.ok)

    def test_live_replay_direct_only_dev_split_against_bench_binary(self) -> None:
        binary = runner.default_binary()
        if not binary.is_file():
            if os.environ.get("BLITZ_REQUIRE_LIVE_TESTS") == "1":
                self.fail(f"BLITZ_REQUIRE_LIVE_TESTS=1 but bench binary missing at {binary}")
            self.skipTest(f"bench binary not built yet at {binary}")
        cases = runner.load_cases(runner.DEFAULT_DATASETS_DIR, "dev")
        for case in cases:
            report = runner.replay_case(case, binary, arms=["direct-only"])
            self.assertTrue(report["passed"], json.dumps(report, indent=2))
            self.assertTrue(report["arms"]["direct-only"]["monitor_ok"])

    def test_live_replay_both_arms_dev_split_against_bench_binary(self) -> None:
        binary = runner.default_binary()
        if not binary.is_file():
            if os.environ.get("BLITZ_REQUIRE_LIVE_TESTS") == "1":
                self.fail(f"BLITZ_REQUIRE_LIVE_TESTS=1 but bench binary missing at {binary}")
            self.skipTest(f"bench binary not built yet at {binary}")
        if not (shutil.which("workerd") and shutil.which("bwrap") and shutil.which("esbuild")):
            if os.environ.get("BLITZ_SANDBOX_TESTS") == "1":
                self.fail("BLITZ_SANDBOX_TESTS=1 but workerd/bwrap/esbuild unavailable on PATH")
            self.skipTest("workerd/bwrap/esbuild unavailable on PATH for live CodeAct replay")
        cases = runner.load_cases(runner.DEFAULT_DATASETS_DIR, "dev")
        for case in cases:
            report = runner.replay_case(case, binary)
            self.assertTrue(report["passed"], json.dumps(report, indent=2))
            self.assertTrue(report["arms"]["direct-only"]["monitor_ok"])
            self.assertTrue(report["arms"]["codeact"]["monitor_ok"])
            # DirectOnly advertises fewer wire bytes than CodeAct on this 2-op surface.
            self.assertLess(
                report["arms"]["direct-only"]["tools_wire_bytes"],
                report["arms"]["codeact"]["tools_wire_bytes"],
            )


if __name__ == "__main__":
    unittest.main()
