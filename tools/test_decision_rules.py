"""Retain the authored statistical decision vectors independently of wire specs."""

from __future__ import annotations

import json
import unittest
from pathlib import Path

import decision_rule
import decision_rule_ab_v1
import decision_rule_insitu_v1

DATA = Path(__file__).resolve().parents[1] / "eval/datasets/decision-rules"


class DecisionRuleTests(unittest.TestCase):
    def vectors(self, name):
        doc = json.loads((DATA / (name + ".json")).read_text())
        self.assertEqual(doc["provenance"], "synthetic")
        self.assertTrue(doc["vectors"])
        self.assertEqual(
            len({vector["id"] for vector in doc["vectors"]}), len(doc["vectors"])
        )
        return doc["params"], doc["vectors"]

    def test_historical_three_arm(self):
        params, vectors = self.vectors("v1")
        for vector in vectors:
            with self.subTest(vector=vector["id"]):
                self.assertEqual(
                    decision_rule.overall(
                        vector["cells"], params, vector["final_look"]
                    ),
                    vector["expect"],
                )

    def test_paired_ab(self):
        params, vectors = self.vectors("ab_v1")
        for vector in vectors:
            with self.subTest(vector=vector["id"]):
                self.assertEqual(
                    decision_rule_ab_v1.evaluate(vector["experiment"], params)[
                        "decision"
                    ],
                    vector["expect"],
                )

    def test_insitu_ab(self):
        params, vectors = self.vectors("insitu_v1")
        for vector in vectors:
            with self.subTest(vector=vector["id"]):
                self.assertEqual(
                    decision_rule_insitu_v1.evaluate(vector["experiment"], params)[
                        "decision"
                    ],
                    vector["expect"],
                )


if __name__ == "__main__":
    unittest.main()
