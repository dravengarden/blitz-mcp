import copy
from dataclasses import replace
import hashlib
import unittest

import ab_summary
from run import (
    CASES, CODEX, EFFORT, FIXTURE, MODEL, PROTOCOL, REPO, account_usage, cost, extract, report,
)
import web_case


def usage(i=30_000, c=20_000, w=0, o=3_000):
    event = {
        "inputTokens": i,
        "cachedInputTokens": c,
        "cacheWriteInputTokens": w,
        "outputTokens": o,
        "reasoningOutputTokens": 100,
        "totalTokens": i + o,
    }
    return {"last": event, "total": dict(event)}


def record(arm="native", **overrides):
    return {
        "schema": 1, "kind": "calibration", "case": "FS-01",
        "fixture_sha256": FIXTURE, "model": MODEL, "effort": EFFORT,
        "codex": CODEX, "protocol": PROTOCOL, "seed": 0, "pair": 1,
        "arm": arm, "position": int(arm == "blitz"), "started": True,
        "outcome": "verified", "agent_turns": 1, "seconds": 1.25,
        "usage_complete": True, "usage_updates": [usage()],
        "mcp_calls": {"example": 2}, **overrides,
    }


class RunnerTest(unittest.TestCase):
    def test_cost_uses_nonoverlapping_categories(self):
        self.assertEqual(cost([usage()]), "0.052")
        self.assertEqual(account_usage([usage()])["totalTokens"], 33_000)

    def test_incomplete_or_unsupported_cost_is_unknown(self):
        for events in ([], [usage(), usage()], [usage(w=1)], [usage(i=280_000)]):
            self.assertIsNone(cost(events))

    def test_cumulative_usage_must_reconcile(self):
        first = usage()
        second = copy.deepcopy(first)
        second["total"] = {key: value * 2 for key, value in first["total"].items()}
        self.assertEqual(cost([first, second]), "0.104")
        second["total"]["totalTokens"] -= 1
        self.assertIsNone(account_usage([first, second]))

    def test_offline_report_preserves_missing_and_failed(self):
        result = report([
            record(), record("blitz", outcome="timeout", usage_complete=False,
                             blitz_read_kinds={"help": 1, "program": 1}),
        ])
        self.assertEqual(result["complete_pairs"], 1)
        self.assertEqual(result["native"]["tokens_per_success"], 33_000)
        self.assertEqual(result["blitz"]["started"], 1)
        self.assertEqual(result["blitz"]["verified"], 0)
        self.assertIsNone(result["blitz"]["tokens_per_success"])
        self.assertIsNone(result["blitz"]["api_equivalent_usd"])
        self.assertEqual(result["blitz"]["blitz_read_kinds_observed"], {"help": 1, "program": 1})
        self.assertEqual(result["blitz"]["usage_updates_observed"], 1)

    def test_duplicate_and_incomplete_pair(self):
        self.assertEqual(report([record()])["incomplete_pairs"], 1)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            report([record(), record()])

    def test_extract_accepts_single_json_object(self):
        self.assertEqual(extract('```json\n{"ok": true}\n```'), {"ok": True})
        for malformed in ("", "[]", '{} {}'):
            with self.assertRaises(ValueError):
                extract(malformed)

    def test_gh01_direct_only_report_counts_complete_pairs(self):
        gh_direct = replace(CASES["GH-01"], direct_only=True)
        result = report([
            record("blitz", case="GH-01", fixture_sha256=gh_direct.digest, position=0,
                   backend={"requests": 4, "response_bytes": 1000}),
            record("direct-only", case="GH-01", fixture_sha256=gh_direct.digest, position=1,
                   backend={"requests": 4, "response_bytes": 1000}),
        ], gh_direct)
        self.assertEqual(result["complete_pairs"], 1)
        self.assertEqual(result["incomplete_pairs"], 0)
        self.assertEqual(result["direct-only"]["verified"], 1)

    def test_web01_direct_only_variant_hashes_direct_only_manifest(self):
        _, meta = web_case.variant("direct-only", "base prompt", REPO)
        expected = hashlib.sha256(
            (REPO / "crates/blitz-filesystem-bench/browser-direct-only.json").read_bytes()
        ).hexdigest()
        self.assertEqual(meta["manifest_sha256"], expected)

    def test_ab_summary_four_family_is_diagnostic(self):
        rows = []
        for idx, case_name in enumerate(("FS-01", "FS-02", "GH-01", "WEB-01")):
            rows.append(record("blitz", case=case_name, pair=f"p{idx}", position=0,
                               usage_updates=[usage(i=50_000, c=10_000, o=4_000)]))
            rows.append(record("direct-only", case=case_name, pair=f"p{idx}", position=1,
                               usage_updates=[usage(i=25_000, c=10_000, o=2_000)]))
        out = ab_summary.build_summary(rows, baseline_arm="blitz", candidate_arm="direct-only")
        self.assertEqual(out["verdict"]["decision"], "diagnostic")
        self.assertIn("below_min_families", out["verdict"]["reasons"])
        self.assertEqual(len(out["per_family"]), 4)

    def test_ab_summary_safety_breach_halts_immediately(self):
        rows = [
            record("blitz", case="FS-01", pair="p0", position=0),
            record("direct-only", case="FS-01", pair="p0", position=1, off_arm=1),
        ]
        out = ab_summary.build_summary(rows, baseline_arm="blitz", candidate_arm="direct-only")
        self.assertEqual(out["verdict"]["decision"], "halt_safety")

    def test_ab_summary_powered_five_family_go(self):
        rows = []
        for fam in ("FS-01", "FS-02", "GH-01", "WEB-01", "EXT-01"):
            for rep in range(3):
                rows.append(record("blitz", case=fam, pair=f"{fam}-{rep}", position=0,
                                   usage_updates=[usage(i=60_000, c=10_000, o=4_000)]))
                rows.append(record("direct-only", case=fam, pair=f"{fam}-{rep}", position=1,
                                   usage_updates=[usage(i=30_000, c=10_000, o=2_000)]))
        out = ab_summary.build_summary(
            rows,
            baseline_arm="blitz",
            candidate_arm="direct-only",
            order_randomized=True,
            cache_controlled=True,
            power_target=0.80,
            registered_looks=[1],
            look_index=1,
            final_look=True,
        )
        self.assertEqual(out["verdict"]["decision"], "go")

    def test_ab_summary_missing_usage_inconclusive(self):
        rows = []
        for fam in ("FS-01", "FS-02", "GH-01", "WEB-01", "EXT-01"):
            for rep in range(3):
                rows.append(record("blitz", case=fam, pair=f"{fam}-{rep}", position=0))
                rows.append(record("direct-only", case=fam, pair=f"{fam}-{rep}", position=1,
                                   usage_complete=(fam != "EXT-01")))
        out = ab_summary.build_summary(
            rows,
            baseline_arm="blitz",
            candidate_arm="direct-only",
            order_randomized=True,
            cache_controlled=True,
            power_target=0.80,
            registered_looks=[1],
            look_index=1,
            final_look=True,
        )
        self.assertEqual(out["verdict"]["decision"], "inconclusive")


if __name__ == "__main__":
    unittest.main()
