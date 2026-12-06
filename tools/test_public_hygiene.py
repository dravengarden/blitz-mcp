"""Apply the existing public-repository hygiene rules to the owned surface."""

import unittest
from unittest.mock import patch

import check_knowledge


class HygieneTests(unittest.TestCase):
    def test_public_tools_eval_and_benchmarks(self):
        roots = [
            check_knowledge.ROOT / name for name in ("benchmarks", "eval", "tools")
        ]
        failures = []
        with patch.object(check_knowledge, "SCAN_ROOTS", roots):
            self.assertGreater(check_knowledge.check_hygiene(failures), 0)
        self.assertEqual(failures, [])


if __name__ == "__main__":
    unittest.main()
