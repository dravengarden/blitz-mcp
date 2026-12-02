import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from web_case import timing


class BrowserTimingTest(unittest.TestCase):
    def test_unique_overlap_ambiguous_and_unattributed(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            spans = [(10.1, 10.2), (10.75, 10.9), (11.9, 12.1)]
            (root / "browser-spans.jsonl").write_text("".join(
                json.dumps({"tool": "browser_navigate", "start": a, "end": b,
                            "bytes": 20, "error": False}) + "\n" for a, b in spans
            ))
            report = timing(root, 10, 13, [
                ("read", 10, 11, 350), ("execute", 10.6, 12, None),
            ])
            self.assertEqual([s["association"] for s in report["browser"]],
                             ["timing_match", "ambiguous", "unattributed"])
            self.assertEqual(report["browser"][0]["mcp_index"], 0)
            self.assertEqual(report["browser"][0]["start_ms"], 100)
            self.assertEqual(report["outside_observed_mcp_ms"], 1000)
