"""Tools/list byte budgets and reconnect invariants."""

from __future__ import annotations

import copy
import unittest

import measure_surface as measure
from check_conformance import canonical_bytes, load_json


def listing() -> dict:
    return {
        "resultType": "complete",
        "ttlMs": 10,
        "cacheScope": "private",
        "tools": [
            {
                "name": "alpha",
                "description": "Résumé",
                "inputSchema": {
                    "type": "object",
                    "properties": {"note": {"type": "string", "description": "☀"}},
                },
            },
            {
                "name": "beta",
                "inputSchema": {"type": "object"},
                "outputSchema": {"type": "object"},
            },
        ],
    }


class SurfaceTests(unittest.TestCase):
    def test_exact_inclusive_utf8_budget(self):
        doc = listing()
        total = sum(
            len(canonical_bytes(tool[key]))
            for tool in doc["tools"]
            for key in ("inputSchema", "outputSchema")
            if key in tool
        )
        measured = measure.measure_listing(doc, total)
        self.assertEqual(measured["schema_bytes"], total)
        self.assertTrue(measured["within_budget"])
        self.assertFalse(measure.measure_listing(doc, total - 1)["within_budget"])
        longer = copy.deepcopy(doc)
        longer["tools"][0]["description"] *= 100
        after = measure.measure_listing(longer, total)
        self.assertEqual(after["schema_bytes"], measured["schema_bytes"])
        self.assertGreater(after["prefix_bytes"], measured["prefix_bytes"])
        self.assertFalse(measure.compare_listings(doc, longer)["prefix_stable"])

    def test_reconnect_and_invalid_catalogs(self):
        a, b = [load_json(path) for path in measure.DEFAULT_LISTINGS]
        self.assertTrue(measure.compare_listings(a, b)["ok"])
        for mutate in (
            lambda doc: doc.update(nextCursor="sample"),
            lambda doc: doc.pop("cacheScope"),
            lambda doc: doc["tools"].append(doc["tools"][0]),
            lambda doc: doc["tools"][0].update(inputSchema={"type": "string"}),
            lambda doc: doc["tools"][0].update(
                outputSchema={"type": "object", "$ref": "#/$defs/missing"}
            ),
            lambda doc: doc.update(ttlMs=-1),
        ):
            doc = listing()
            mutate(doc)
            with self.assertRaises(ValueError):
                measure.measure_listing(doc)
        with self.assertRaises(ValueError):
            measure.measure_listing(listing(), -1)

    def test_order_drift_fails_even_if_budget_satisfied(self):
        original = listing()
        reordered = copy.deepcopy(original)
        reordered["tools"].reverse()
        result = measure.compare_listings(original, reordered)
        self.assertTrue(result["reconnect"]["within_budget"])
        self.assertFalse(result["reconnect"]["ordered"])
        self.assertFalse(result["ok"])


if __name__ == "__main__":
    unittest.main()
