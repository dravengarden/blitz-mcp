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

    def test_direct_write_discovery_changes_only_instructions(self):
        from run import REPO
        from web_case import variant

        plain, settings = variant("direct", "same task", REPO)
        hinted, hinted_settings = variant("direct-hint", "same task", REPO)
        self.assertEqual(plain, hinted)
        self.assertEqual(settings["manifest_sha256"], hinted_settings["manifest_sha256"])
        self.assertEqual(settings["prompt_sha256"], hinted_settings["prompt_sha256"])
        self.assertIsNone(settings["instructions_sha256"])
        self.assertGreater(hinted_settings["hint_bytes"], 0)
