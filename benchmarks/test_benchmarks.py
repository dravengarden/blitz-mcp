"""All comparisons are reproducible and use zero model or network calls."""

from __future__ import annotations

import copy
import unittest

from benchmarks import run as benchmark


class BenchmarkTests(unittest.TestCase):
    def test_reproducible_five_paradigms(self):
        first = benchmark.run(codeact=True)
        self.assertEqual(first, benchmark.run(codeact=True))
        self.assertEqual(first["actual_model_tokens"], 0)
        self.assertEqual(first["model_calls"], 0)
        rows = {row["paradigm"]: row for row in first["paradigms"]}
        self.assertEqual(
            set(rows),
            {
                "flat_tools",
                "client_tool_search",
                "client_ptc_strict_output_schema",
                "skills_over_mcp",
                "optional_codeact",
            },
        )
        flat = rows["flat_tools"]
        for row in rows.values():
            self.assertEqual(row["backend_tool_calls"], 2)
            self.assertEqual(row["backend_result_bytes"], flat["backend_result_bytes"])
            self.assertEqual(
                row["estimated_context_tokens"], (row["context_bytes"] + 3) // 4
            )
            self.assertEqual(
                row["context_bytes_saved_vs_flat"],
                flat["context_bytes"] - row["context_bytes"],
            )
        search = rows["client_tool_search"]
        self.assertLess(search["prefix_bytes"], flat["prefix_bytes"])
        self.assertGreater(search["provider_catalog_bytes"], search["prefix_bytes"])
        self.assertLess(
            rows["client_ptc_strict_output_schema"]["interaction_bytes"],
            flat["interaction_bytes"],
        )
        self.assertEqual(
            benchmark.run()["paradigms"][-1],
            {"paradigm": "optional_codeact", "status": "disabled"},
        )

    def test_ptc_rejects_non_strict_schema_and_inconsistent_fixture(self):
        catalog = benchmark.load_json(benchmark.DATASETS / "tools-list.json")
        workload = benchmark.fixture("report-review.json")
        skill = (benchmark.DATASETS / "report-review/SKILL.md").read_text()
        bad = copy.deepcopy(catalog)
        tool = next(t for t in bad["result"]["tools"] if t["name"] == "list_reports")
        tool["outputSchema"]["properties"]["reports"]["items"][
            "additionalProperties"
        ] = True
        with self.assertRaises(ValueError):
            benchmark.compare_paradigms(bad, workload, skill, codeact=True)
        workload["expected"]["count"] = 0
        with self.assertRaises(ValueError):
            benchmark.compare_paradigms(catalog, workload, skill, codeact=True)

    def test_overflow_boundary_and_lazy_context_savings(self):
        text = "Résumé sample. "
        full = benchmark.overflow_case(text, 400, 0)
        n = full["inline_context_bytes"]
        self.assertEqual(
            n,
            len(benchmark.canonical_bytes(benchmark.full_result({"text": text * 400}))),
        )
        self.assertTrue(benchmark.overflow_case(text, 400, n - 1)["overflow"])
        exact = benchmark.overflow_case(text, 400, n)
        self.assertFalse(exact["overflow"])
        self.assertEqual(exact["initial_bytes_saved"], 0)
        self.assertGreater(full["initial_bytes_saved"], 0)
        self.assertLess(
            full["initial_estimated_tokens"], full["inline_estimated_tokens"]
        )
        self.assertGreater(
            full["follow_link_context_bytes"], full["inline_context_bytes"]
        )

    def test_prompt_cache_prefix_and_policy(self):
        initial = benchmark.load_json(benchmark.DATASETS / "tools-list.json")
        reconnected = benchmark.load_json(
            benchmark.DATASETS / "tools-list-reconnect.json"
        )
        self.assertTrue(benchmark.compare_listings(initial, reconnected)["ok"])
        for key, value in (("ttlMs", 999), ("cacheScope", "private")):
            mutated = copy.deepcopy(reconnected)
            mutated["result"][key] = value
            report = benchmark.compare_listings(initial, mutated)
            self.assertTrue(report["prefix_stable"])
            self.assertFalse(report["cache_policy_stable"])
            self.assertFalse(report["ok"])
        mutated = copy.deepcopy(reconnected)
        mutated["result"]["tools"].reverse()
        report = benchmark.compare_listings(initial, mutated)
        self.assertFalse(report["reconnect"]["ordered"])
        self.assertFalse(report["prefix_stable"])
        self.assertFalse(report["ok"])
        self.assertTrue(
            benchmark.cache_reusable(1000, "public", 999, same_principal=False)
        )
        self.assertFalse(
            benchmark.cache_reusable(1000, "public", 1000, same_principal=True)
        )
        self.assertFalse(
            benchmark.cache_reusable(1000, "private", 1, same_principal=False)
        )
        self.assertTrue(
            benchmark.cache_reusable(1000, "private", 1, same_principal=True)
        )
        self.assertFalse(benchmark.cache_reusable(0, "public", 0, same_principal=True))
        self.assertFalse(
            benchmark.cache_reusable(10, "private", -1, same_principal=True)
        )

    def test_matrix_validates_all_five_clients_and_closed_dimensions(self):
        matrix = benchmark.fixture("client-matrix.json")
        benchmark.validate_client_matrix(matrix)
        self.assertEqual(
            {row["client"] for row in matrix["clients"]},
            {"Claude Code", "Codex", "Antigravity", "VS Code Copilot", "Cursor"},
        )
        # Exercise every enum without asserting real host capabilities.
        matrix["clients"][0]["capabilities"].update(
            toolSearch="supported",
            ptc="opt-in",
            skills="unsupported",
        )
        matrix["clients"][0]["behavior"].update(toolLoading="deferred")
        benchmark.validate_client_matrix(matrix)
        for mutate in (
            lambda doc: doc["clients"].pop(),
            lambda doc: doc["clients"][0].update(client="Cursor"),
            lambda doc: doc["clients"][0]["capabilities"].update(skills="arbitrary"),
            lambda doc: doc["clients"][0]["capabilities"].update(
                experimental20270330="supported"
            ),
            lambda doc: doc["clients"][0]["behavior"].update(extra="unbounded"),
            lambda doc: doc.update(provenance="captured"),
        ):
            altered = copy.deepcopy(matrix)
            mutate(altered)
            with self.assertRaises(ValueError):
                benchmark.validate_client_matrix(altered)


if __name__ == "__main__":
    unittest.main()
