import copy
import unittest

from grade_fs02 import grade


ANSWER = {
    "items": [
        {"id": "R12", "window_hours": 20, "owner": "Platform Operations",
         "status": "ready", "reason": "approved", "baseline": "policy/orchard.md",
         "changes": ["changes/c09.md", "changes/c03.md"], "decision": "decisions/d05.md"},
        {"id": "R37", "window_hours": 36, "owner": "Service Reliability",
         "status": "blocked", "reason": "approval_revoked", "baseline": "policy/seacliff.md",
         "changes": ["changes/c21.md"], "decision": "decisions/d80.md"},
        {"id": "R88", "window_hours": 8, "owner": "Database Reliability",
         "status": "blocked", "reason": "wrong_approver", "baseline": "policy/pinegate.md",
         "changes": ["changes/c42.md"], "decision": "decisions/d41.md"},
    ],
    "excluded": [
        {"file": "changes/c08.md", "reason": "draft"},
        {"file": "changes/c17.md", "reason": "superseded"},
        {"file": "changes/c19.md", "reason": "wrong_scope"},
        {"file": "changes/c90.md", "reason": "future_effective"},
        {"file": "decisions/d04.md", "reason": "stale_change"},
        {"file": "decisions/d11.md", "reason": "after_cutoff"},
        {"file": "decisions/d22.md", "reason": "superseded"},
    ],
}


class ReleaseAuditTest(unittest.TestCase):
    def test_per_field_precedence_and_decisions(self):
        self.assertTrue(grade(ANSWER))
        for index, field, incorrect in (
            (0, "changes", ["changes/c09.md"]),
            (0, "decision", "decisions/d04.md"),
            (1, "window_hours", 30),
            (1, "decision", "decisions/d22.md"),
            (1, "decision", "decisions/d11.md"),
            (2, "status", "ready"),
        ):
            with self.subTest(index=index, field=field, incorrect=incorrect):
                answer = copy.deepcopy(ANSWER)
                answer["items"][index][field] = incorrect
                self.assertFalse(grade(answer))

    def test_exclusions_are_required(self):
        answer = copy.deepcopy(ANSWER)
        answer["excluded"][4]["reason"] = "superseded"
        self.assertFalse(grade(answer))
        answer["excluded"].pop()
        self.assertFalse(grade(answer))
