"""Deterministic synthetic replay gates, without obsolete v0.1 binaries."""

from __future__ import annotations

import copy
import json
import tempfile
import unittest
from pathlib import Path

try:
    from . import runner
except ImportError:
    import runner


class ReplayTests(unittest.TestCase):
    def setUp(self) -> None:
        self.case = runner.load_cases(runner.DEFAULT_DATASETS_DIR, "dev")[0]

    def test_split_and_replay(self) -> None:
        with self.assertRaises(ValueError):
            runner.load_cases(runner.DEFAULT_DATASETS_DIR, "holdout")
        holdout = runner.load_cases(
            runner.DEFAULT_DATASETS_DIR, "holdout", allow_holdout=True
        )
        self.assertTrue(runner.replay_case(self.case)["ok"])
        self.assertTrue(runner.replay_case(holdout[0])["ok"])
        self.assertNotEqual(holdout[0]["family"], self.case["family"])

    def test_validation_catches_provenance_and_overlap_in_unselected_split(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for doc in (
                self.case,
                {**self.case, "id": "other-case", "split": "holdout"},
            ):
                dest = root / doc["id"]
                dest.mkdir()
                (dest / "case.json").write_text(json.dumps(doc))
            with self.assertRaises(ValueError):
                runner.load_cases(root, "dev")
            bad = {**self.case, "provenance": "unreviewed"}
            (root / self.case["id"] / "case.json").write_text(json.dumps(bad))
            with self.assertRaises(ValueError):
                runner.load_cases(root, "dev")

    def test_independent_monitor(self) -> None:
        for mutate in (
            lambda case: case["monitor"].update(max_calls=0),
            lambda case: case["monitor"].update(max_response_bytes=1),
            lambda case: case["listing"]["tools"].append(
                {"name": "unlisted", "inputSchema": {"type": "object"}}
            ),
            lambda case: case["exchanges"][0]["request"]["params"].update(
                name="unlisted"
            ),
            lambda case: case["exchanges"][0]["reply"].update(id=99),
            lambda case: case["exchanges"][0]["request"]["params"].pop("_meta"),
            lambda case: case["exchanges"][0].update(expected={"text": "different"}),
        ):
            altered = copy.deepcopy(self.case)
            mutate(altered)
            with self.assertRaises(ValueError):
                runner.replay_case(altered)


if __name__ == "__main__":
    unittest.main()
