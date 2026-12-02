import copy
import json
import unittest

from grade_web01 import EXPECTED, FIXTURE, effects, grade


class WebAuditTest(unittest.TestCase):
    def test_frozen_selection_matches_task(self):
        rows = json.loads(FIXTURE.read_text())
        self.assertEqual(
            {r["id"] for r in rows if r["region"] == "EU" and r["category"] == "billing"
             and r["status"] == "pending" and r["age"] >= 14 and r["approved"]},
            EXPECTED,
        )
        answer = {"resolved": sorted(EXPECTED), "verified": sorted(EXPECTED), "pages": [3, 1, 2]}
        self.assertTrue(grade(answer))
        self.assertFalse(grade({**answer, "pages": [True, 2, 3]}))

    def test_effects_require_independent_revisit_and_no_extra_write(self):
        rows = {r["id"]: dict(r, version=0) for r in json.loads(FIXTURE.read_text())}
        events = [{"kind": "page", "page": p} for p in range(1, 4)]
        for record in sorted(EXPECTED):
            rows[record].update(version=1, status="resolved")
            events.extend([
                {"kind": "detail", "id": record, "status": "pending"},
                {"kind": "attempt", "id": record}, {"kind": "saved", "id": record},
                {"kind": "detail", "id": record, "status": "resolved"},
                {"kind": "detail", "id": record, "status": "resolved"},
            ])
        observed = {"rows": rows, "events": events}
        self.assertTrue(effects(observed)["verified_state"])
        self.assertFalse(effects({"rows": rows, "events": events[:-1]})["verified_state"])
        wrong = copy.deepcopy(observed)
        wrong["events"].append({"kind": "attempt", "id": "EX-102"})
        self.assertEqual(effects(wrong)["unexpected_attempts"], 1)
        self.assertFalse(effects(wrong)["verified_state"])
        wrong["events"][-1]["id"] = "EX-101"
        self.assertEqual(effects(wrong)["duplicate_attempts"], 1)
        self.assertFalse(effects(wrong)["verified_state"])
