"""Regression tests for the offline corpus checker (not SDK conformance)."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import check_conformance as cc


class EncodingAndHygieneTests(unittest.TestCase):
    def test_canonical_bytes_and_digest_ignore_object_order(self):
        one = {"z": [1, True, None], "a": "<sample>"}
        two = {"a": "<sample>", "z": [1, True, None]}
        expected = b'{"a":"<sample>","z":[1,true,null]}'
        self.assertEqual(cc.canonical_bytes(one), expected)
        self.assertEqual(cc.canonical_bytes(two), expected)
        self.assertEqual(
            cc.json_digest(one), "sha256:" + hashlib.sha256(expected).hexdigest()
        )

    def test_non_interoperable_json_values_are_rejected(self):
        for value in (1.5, 2**53, {"\u00e9": 1}, "\ud800"):
            with self.subTest(value=repr(value)), self.assertRaises(cc.CheckFailure):
                cc.canonical_bytes(value)

    def test_duplicate_json_keys_and_nonfinite_values_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "fixture.json"
            for raw in ('{"id":1,"id":2}', '{"value":NaN}'):
                path.write_text(raw, encoding="utf-8")
                with self.assertRaises(cc.CheckFailure):
                    cc.load_json(path)

    def test_hygiene_redacts_pattern_matches(self):
        # A synthetic marker with the shape of a forbidden credential, not a credential.
        marker = "gh" + "p_" + "A" * 30
        with self.assertRaises(cc.CheckFailure) as raised:
            cc.hygiene(marker)
        self.assertNotIn(marker, str(raised.exception))

    def test_hygiene_requires_example_hosts(self):
        cc.hygiene("https://example.test/mcp")
        with self.assertRaises(cc.CheckFailure):
            cc.hygiene("https://" + "nonfixture" + ".localhost/mcp")


class CorpusTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for directory in ("spec", "conformance"):
            shutil.copytree(
                ROOT / directory,
                self.root / directory,
                ignore=shutil.ignore_patterns("__pycache__"),
            )

    def change_vector(self, callback):
        path = self.root / "conformance" / "resources" / "vectors.json"
        data = cc.load_json(path)
        callback(data["vectors"])
        path.write_text(json.dumps(data), encoding="utf-8")

    def test_checked_in_corpus(self):
        with contextlib.redirect_stdout(io.StringIO()):
            cc.run(self.root)

    def test_semantic_vector_drift_fails_even_when_rebuilding_digests(self):
        def alter(vectors):
            case = next(case for case in vectors if case["id"] == "cache-expired")
            case["expected"] = True

        self.change_vector(alter)
        with self.assertRaisesRegex(cc.CheckFailure, "expected outcome mismatch"):
            cc.run(self.root, print_digests=True)

    def test_digest_detects_non_semantic_fixture_drift(self):
        self.change_vector(
            lambda vectors: vectors[0].update(description="Changed sample description.")
        )
        with self.assertRaisesRegex(cc.CheckFailure, "vector digest index mismatch"):
            cc.run(self.root)

    def test_duplicate_vector_id_is_rejected(self):
        self.change_vector(lambda vectors: vectors.append(vectors[0]))
        with self.assertRaisesRegex(cc.CheckFailure, "duplicate vector ID"):
            cc.run(self.root, print_digests=True)

    def test_missing_suite_is_rejected(self):
        (self.root / "conformance" / "resources" / "vectors.json").unlink()
        with self.assertRaisesRegex(
            cc.CheckFailure, "missing or unexpected vector documents"
        ):
            cc.run(self.root)

    def test_invalid_schema_is_rejected(self):
        schema = {
            "$schema": cc.DIALECT,
            "$id": cc.SCHEMA_BASE + "bad.schema.json",
            "required": "name",
        }
        path = self.root / "spec" / "bad.schema.json"
        path.write_text(json.dumps(schema), encoding="utf-8")
        with self.assertRaisesRegex(cc.CheckFailure, "invalid JSON Schema"):
            cc.SchemaCatalog(self.root / "spec")

    def test_bad_reference_is_rejected_without_network(self):
        schema = {
            "$schema": cc.DIALECT,
            "$id": cc.SCHEMA_BASE + "bad.schema.json",
            "$ref": "missing.schema.json",
        }
        path = self.root / "spec" / "bad.schema.json"
        path.write_text(json.dumps(schema), encoding="utf-8")
        with self.assertRaisesRegex(cc.CheckFailure, "non-local schema reference"):
            cc.SchemaCatalog(self.root / "spec")

    def test_stable_schema_cannot_reference_preview(self):
        path = self.root / "spec" / "2026-07-28" / "bad.schema.json"
        schema = {
            "$schema": cc.DIALECT,
            "$id": cc.SCHEMA_BASE + "2026-07-28/bad.schema.json",
            "$ref": "../experimental/2027-03-30/core.schema.json#/$defs/RequestMetaObject",
        }
        path.write_text(json.dumps(schema), encoding="utf-8")
        with self.assertRaisesRegex(
            cc.CheckFailure, "stable schema depends on experimental"
        ):
            cc.SchemaCatalog(self.root / "spec")


class SkillDirectoryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.catalog = cc.SchemaCatalog(ROOT / "spec")

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.skill = self.root / "sample-notes"
        self.skill.mkdir()
        self.entrypoint = self.skill / "SKILL.md"
        self.entrypoint.write_text(
            "---\nname: sample-notes\ndescription: Sample notes.\n---\n# Sample\n",
            encoding="utf-8",
        )

    def test_nested_skill_counts_its_files_in_both_manifests(self):
        nested = self.skill / "nested-notes"
        nested.mkdir()
        (nested / "SKILL.md").write_text(
            "---\nname: nested-notes\ndescription: Nested notes.\n---\n# Nested\n",
            encoding="utf-8",
        )
        (nested / "sample.bin").write_bytes(b"\x00\x01\xff")
        self.assertEqual(cc.check_skills_dir(self.root, self.catalog), (2, 5))

    def test_detached_manifest_is_checked_against_raw_bytes(self):
        supporting = self.skill / "guide.txt"
        supporting.write_bytes(b"Sample\r\n")
        manifest = {
            "uri": "skill://sample-notes/SKILL.md",
            "frontmatter": {"name": "sample-notes", "description": "Sample notes."},
            "resources": [
                {
                    "uri": "skill://sample-notes/" + path.name,
                    "size": path.stat().st_size,
                    "digest": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest(),
                }
                for path in (supporting, self.entrypoint)
            ],
        }
        (self.root / "sample-notes.manifest.json").write_text(
            json.dumps(manifest), encoding="utf-8"
        )
        self.assertEqual(cc.check_skills_dir(self.root, self.catalog), (1, 2))
        supporting.write_bytes(b"sample\r\n")
        with self.assertRaisesRegex(
            cc.CheckFailure, "detached skill manifest mismatch"
        ):
            cc.check_skills_dir(self.root, self.catalog)

    def test_duplicate_yaml_frontmatter_is_rejected(self):
        self.entrypoint.write_text(
            "---\nname: sample-notes\nname: other\ndescription: Sample.\n---\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(cc.CheckFailure, "invalid frontmatter"):
            cc.check_skills_dir(self.root, self.catalog)

    def test_linked_file_is_rejected(self):
        (self.skill / "guide.txt").symlink_to(self.entrypoint)
        with self.assertRaisesRegex(cc.CheckFailure, "symlink"):
            cc.check_skills_dir(self.root, self.catalog)


if __name__ == "__main__":
    unittest.main()
