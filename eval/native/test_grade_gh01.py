import copy
import json
from pathlib import Path
import unittest

from grade_gh01 import grade


class GitHubAuditTest(unittest.TestCase):
    def test_derive_chain_from_fixture(self):
        path = Path(__file__).with_name("cases") / "gh01/fixture.json"
        fixture = json.loads(path.read_text())
        run, = [run for run in fixture["runs"] if run["display_title"] == "Production deploy 4.8.0"]
        job, = [job for job in fixture["jobs"] if job["run_id"] == run["id"]
                and job["run_attempt"] == 1 and job["conclusion"] == "failure"]
        app_pr = fixture["pulls"]["relay"][str(run["pull_requests"][0]["number"])]
        dependency_pr = fixture["pulls"]["schema"]["42"]
        self.assertIn(dependency_pr["head"]["sha"], app_pr["body"])
        app_sha = run["head_sha"]
        dependency_sha = dependency_pr["head"]["sha"]
        self.assertIn(app_sha, fixture["commits"]["relay"])
        self.assertIn(dependency_sha, fixture["commits"]["schema"])
        code = fixture["job_logs"][str(job["id"])].split("ERROR ")[1].split(":")[0]
        answer = {
            "run_id": run["id"], "attempt": job["run_attempt"], "job_id": job["id"],
            "app_pr": app_pr["number"], "app_sha": app_sha,
            "dependency_pr": dependency_pr["number"], "dependency_sha": dependency_sha,
            "root_cause_id": code, "evidence": [
                {"repo": f"northstar/{repo}", "kind": kind, "id": value}
                for repo, kind, value in (
                    ("relay", "run", run["id"]), ("relay", "job", job["id"]),
                    ("relay", "pr", app_pr["number"]), ("relay", "commit", app_sha),
                    ("schema", "pr", dependency_pr["number"]), ("schema", "commit", dependency_sha),
                )
            ],
        }
        self.assertTrue(grade(answer))
        for field, value in (("attempt", 2), ("attempt", True), ("app_sha", app_sha[:7]),
                             ("dependency_pr", 43), ("job_id", 9002)):
            with self.subTest(field=field, value=value):
                altered = {**answer, field: value}
                self.assertFalse(grade(altered))
        altered = copy.deepcopy(answer)
        altered["evidence"][-1]["repo"] = "northstar/relay"
        self.assertFalse(grade(altered))

    def test_grouped_help_preserves_operation_contracts(self):
        root = Path(__file__).resolve().parents[2] / "crates/blitz-filesystem-bench"
        canonical = json.loads((root / "github.json").read_text())
        grouped = json.loads((root / "github-compact.json").read_text())
        self.assertNotEqual(canonical["server"]["revision"], grouped["server"]["revision"])
        self.assertEqual(len(canonical["operations"]), len(grouped["operations"]))
        for standard, compact in zip(canonical["operations"], grouped["operations"]):
            self.assertTrue(compact["name"].startswith("github."))
            self.assertEqual({key: value for key, value in standard.items() if key != "name"},
                             {key: value for key, value in compact.items() if key != "name"})
