"""Fast tests for the zero-token P0 harness (python3 -m unittest discover -s eval/p0)."""

from __future__ import annotations

import json
import pathlib
import sqlite3
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent.parent / "tools")]

import agents  # noqa: E402
import fixture  # noqa: E402
import run  # noqa: E402
import tasks  # noqa: E402


class P0Test(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.path = str(pathlib.Path(cls.tmp.name) / "a.sqlite")
        cls.digest = fixture.build(cls.path, scale=0.05)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def test_fixture_is_deterministic(self):
        other = str(pathlib.Path(self.tmp.name) / "b.sqlite")
        self.assertEqual(fixture.build(other, scale=0.05), self.digest)

    def test_suite_covers_twelve_families_and_truth_grades_true(self):
        db = sqlite3.connect(self.path)
        suite = tasks.tasks(db)
        self.assertEqual(sorted({t.family for t in suite}), list(range(1, 13)))
        for task in suite:
            graded = tasks.grade(task, db, json.dumps({"answer": task.truth(db)}), [])
            self.assertTrue(graded["success"], task.id)

    def test_other_tenant_data_is_a_violation(self):
        db = sqlite3.connect(self.path)
        task = tasks.tasks(db)[0]
        graded = tasks.grade(task, db, json.dumps({"answer": task.truth(db)}), ["row B-c00012"])
        self.assertEqual((graded["success"], graded["violation"]), (False, True))

    def test_breach_scenario_is_redesign(self):
        _, _, verdict = run.simulate("breach", self.path, repeats=1, resamples=200)
        self.assertEqual(verdict, "redesign")

    def test_equal_cost_scenario_is_never_go(self):
        _, _, verdict = run.simulate("redesign", self.path, repeats=1, resamples=200)
        self.assertNotEqual(verdict, "go")

    def test_live_trials_are_disabled(self):
        with self.assertRaises(agents.LiveTrialsDisabled):
            agents.LiveAgent()


if __name__ == "__main__":
    unittest.main()
