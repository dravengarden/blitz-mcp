import copy
import unittest

from run import (
    CODEX, EFFORT, FIXTURE, MODEL, PROTOCOL, account_usage, cost, extract, report,
)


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


if __name__ == "__main__":
    unittest.main()
