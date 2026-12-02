import unittest

from grade_fs01 import grade


class GradeFS01Test(unittest.TestCase):
    def setUp(self):
        self.answer = {
            "vendors": [
                {
                    "vendor": "Northstar Supply",
                    "notice_days": 60,
                    "notice_file": "agreements/northstar-a1.md",
                    "notice_section": "§2",
                    "approval_owner": "Legal Operations",
                    "approval_file": "agreements/northstar-base.md",
                    "approval_section": "§7",
                },
                {
                    "vendor": "Shoreline Logistics",
                    "notice_days": 45,
                    "notice_file": "agreements/shoreline-base.md",
                    "notice_section": "§3",
                    "approval_owner": "Procurement Operations",
                    "approval_file": "agreements/shoreline-a1.md",
                    "approval_section": "§1",
                },
            ],
            "excluded": [
                {"file": "archive/northstar-a2.md", "reason": "draft"},
                {
                    "file": "agreements/shoreline-a2.md",
                    "reason": "future_effective_date",
                },
            ],
        }

    def test_order_does_not_affect_correctness(self):
        self.answer["vendors"].reverse()
        self.answer["excluded"].reverse()
        self.assertTrue(grade(self.answer))

    def test_draft_and_future_terms_fail(self):
        for index, days in ((0, 30), (1, 75)):
            with self.subTest(index=index):
                vendor = self.answer["vendors"][index]
                previous = vendor["notice_days"]
                vendor["notice_days"] = days
                self.assertFalse(grade(self.answer))
                vendor["notice_days"] = previous

    def test_right_value_with_wrong_source_fails(self):
        self.answer["vendors"][0]["approval_section"] = "§4"
        self.assertFalse(grade(self.answer))

    def test_duplicate_vendor_fails(self):
        self.answer["vendors"][1] = self.answer["vendors"][0]
        self.assertFalse(grade(self.answer))

    def test_duplicate_exclusion_fails(self):
        self.answer["excluded"][1] = self.answer["excluded"][0]
        self.assertFalse(grade(self.answer))

    def test_fractional_representation_fails(self):
        self.answer["vendors"][0]["notice_days"] = 60.0
        self.assertFalse(grade(self.answer))


if __name__ == "__main__":
    unittest.main()
