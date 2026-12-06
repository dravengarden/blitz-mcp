"""Offline validation of official referee pin, argv, lifecycle and failures."""

from __future__ import annotations

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run_official_conformance as official
from interop_support import CLI, LANGUAGES, RunFailure


class OfficialConformanceTests(unittest.TestCase):
    def test_pin_matches_committed_lock(self):
        declared = json.loads((official.REFEREE_DIR / "package.json").read_text())
        lock = json.loads((official.REFEREE_DIR / "package-lock.json").read_text())
        self.assertEqual(
            declared["dependencies"][official.REFEREE_PACKAGE], official.REFEREE_VERSION
        )
        self.assertEqual(
            lock["packages"]["node_modules/" + official.REFEREE_PACKAGE]["version"],
            official.REFEREE_VERSION,
        )
        self.assertTrue(
            all(
                data.get("version") and data.get("integrity")
                for path, data in lock["packages"].items()
                if path
            )
        )

    def test_dry_run_all_languages_no_io(self):
        with (
            patch.object(official, "install_referee") as install,
            patch.object(official, "prepare_cli") as prepare,
        ):
            with contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertEqual(official.main(["--dry-run"]), 0)
            install.assert_not_called()
            prepare.assert_not_called()
        plan = json.loads(output.getvalue())
        self.assertEqual([run["server"] for run in plan["runs"]], list(LANGUAGES))
        for run in plan["runs"]:
            self.assertEqual(
                run["argv"],
                [
                    "conformance",
                    "server",
                    "--url",
                    "http://127.0.0.1:<port>/mcp",
                    "--requirements",
                    "2026-07-28",
                ],
            )
        self.assertEqual(
            official.referee_args("http://127.0.0.1:1234/mcp", "server-stateless")[-4:],
            ["--scenario", "server-stateless", "--spec-version", "2026-07-28"],
        )
        with self.assertRaises(ValueError):
            official.referee_args("http://127.0.0.1:1234/mcp", "--verbose")

    def test_run_propagates_failure_and_reaps_server(self):
        lifecycle = []

        @contextlib.contextmanager
        def serve(cli):
            lifecycle.append(("start", cli.language))
            try:
                yield "http://127.0.0.1:5678/mcp"
            finally:
                lifecycle.append(("stop", cli.language))

        with (
            tempfile.TemporaryDirectory() as directory,
            patch.object(official, "install_referee"),
            patch.object(
                official,
                "prepare_cli",
                side_effect=lambda lang, _: CLI(lang, ("fixture",)),
            ),
            patch.object(official, "http_server", side_effect=serve),
            patch.object(
                official, "invoke", side_effect=[b"", RunFailure("exit_nonzero")]
            ) as invoke,
        ):
            root = Path(directory)
            report = official.run_conformance(
                ("ts", "python"), scenario=None, results_dir=root, timeout=20
            )
            self.assertFalse(report["ok"])
            self.assertEqual(
                report["runs"],
                [
                    {"server": "ts", "ok": True},
                    {
                        "server": "python",
                        "ok": False,
                        "phase": "referee",
                        "reason": "exit_nonzero",
                    },
                ],
            )
            self.assertEqual(
                lifecycle,
                [
                    ("start", "ts"),
                    ("stop", "ts"),
                    ("start", "python"),
                    ("stop", "python"),
                ],
            )
            command = invoke.call_args_list[0].args[0]
            self.assertEqual(command[-2:], ["--output-dir", str(root / "ts")])
            self.assertNotIn("--expected-failures", command)


if __name__ == "__main__":
    unittest.main()
