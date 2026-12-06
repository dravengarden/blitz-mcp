"""Offline runner-contract tests; the full 16-pair run is a separate gate."""

from __future__ import annotations

import contextlib
import unittest
from unittest.mock import patch

import run_interop_matrix as matrix
from check_conformance import canonical_bytes, sha256
from interop_support import CLI, LANGUAGES


class InteropTests(unittest.TestCase):
    def test_cli_invocations_and_stdio_capability(self):
        clients = {
            language: CLI(language, (language, "fixture")) for language in LANGUAGES
        }
        endpoint = "http://127.0.0.1:1234/mcp"
        supported = 0
        for client in clients.values():
            command = client.http_argv(
                endpoint,
                "tools/call",
                params={"name": "echo", "arguments": {"text": "sample"}},
            )
            self.assertIn("-mode=client", command)
            self.assertIn("-transport=http", command)
            self.assertIn(
                '-params={"name":"echo","arguments":{"text":"sample"}}', command
            )
            for server in clients.values():
                child = client.stdio_probe_argv(server)
                if child is None:
                    self.assertEqual(client.language, "go")
                    self.assertNotEqual(server.language, "go")
                else:
                    supported += 1
                    if client.language in ("ts", "rust"):
                        self.assertEqual(
                            child[-len(server.server_argv()) :], server.server_argv()
                        )
                    if client.language == "python":
                        self.assertIn("--command-arg=-transport=stdio", child)
        self.assertEqual(supported, 13)
        with self.assertRaises(ValueError):
            clients["rust"].server_argv(port=1234, preview=True)
        self.assertIn(
            "-preview",
            clients["python"].http_argv(endpoint, "events/list", preview=True),
        )

    def test_complete_matrix_and_failed_pair_are_reported(self):
        seen = []

        @contextlib.contextmanager
        def serve(cli, **kwargs):
            yield "http://127.0.0.1:1234/mcp"

        def checks(ok):
            return matrix.Checks([{"check": "fixture", "ok": ok}])

        def pair(client, server, *_):
            seen.append((client.language, server.language))
            return checks((client.language, server.language) != ("ts", "rust"))

        def stdio(client, server, _):
            return {
                "client": client.language,
                "server": server.language,
                "status": "unsupported"
                if client.stdio_probe_argv(server) is None
                else "passed",
            }

        with (
            patch.object(
                matrix, "prepare_cli", side_effect=lambda lang, _: CLI(lang, (lang,))
            ),
            patch.object(matrix, "http_server", side_effect=serve),
            patch.object(matrix, "server_checks", return_value=checks(True)),
            patch.object(matrix, "pair_checks", side_effect=pair),
            patch.object(matrix, "stdio_check", side_effect=stdio),
            patch.object(matrix, "preview_native_checks") as preview,
        ):
            report = matrix.run_matrix(preview=False, timeout=1)
        preview.assert_not_called()
        self.assertEqual(
            set(seen),
            {(client, server) for client in LANGUAGES for server in LANGUAGES},
        )
        self.assertEqual(len(report["http_pairs"]), 16)
        self.assertFalse(report["ok"])
        self.assertEqual(sum(not row["ok"] for row in report["http_pairs"]), 1)

    def test_skill_integrity_is_based_on_read_bytes(self):
        entry = {
            "uri": matrix.SKILL_URI,
            "frontmatter": {"name": "demo", "description": "Sample notes"},
            "resources": [
                {"uri": uri, "digest": sha256(raw), "size": len(raw)}
                for uri, raw in matrix.DEMO_FILES.items()
            ],
        }

        def read(uri):
            return {
                "resultType": "complete",
                "ttlMs": 0,
                "cacheScope": "private",
                "contents": [{"uri": uri, "text": matrix.DEMO_FILES[uri].decode()}],
            }

        matrix.verify_skill_bytes(entry, read)
        with self.assertRaises(ValueError):
            matrix.verify_skill_bytes(
                entry,
                lambda uri: {
                    **read(uri),
                    "contents": [{"uri": uri, "text": "Changed synthetic content"}],
                },
            )

    def test_overflow_checks_payload_size_and_value(self):
        original = {
            "resultType": "complete",
            "content": [],
            "structuredContent": {"text": "Sample report. " * 256},
        }
        raw = canonical_bytes(original)
        uri = "mem://samples/overflow/result"
        compact = {
            "resultType": "complete",
            "content": [
                {
                    "type": "resource_link",
                    "uri": uri,
                    "name": "Full result",
                    "mimeType": "application/json",
                    "size": len(raw),
                }
            ],
            "structuredContent": {"overflow": True, "sizeBytes": len(raw)},
        }

        def read(target):
            self.assertEqual(target, uri)
            return {
                "resultType": "complete",
                "ttlMs": 1000,
                "cacheScope": "private",
                "contents": [
                    {"uri": uri, "mimeType": "application/json", "text": raw.decode()}
                ],
            }

        matrix.check_overflow(compact, read)
        with self.assertRaises(ValueError):
            matrix.check_overflow(
                compact, lambda target: {**read(target), "cacheScope": "public"}
            )
        with self.assertRaises(ValueError):
            matrix.check_overflow(
                compact,
                lambda target: {
                    **read(target),
                    "contents": [{"uri": uri, "text": "{}"}],
                },
            )


if __name__ == "__main__":
    unittest.main()
