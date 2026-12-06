"""Stateless projection, actual stdio forwarding, and local sink privacy."""

from __future__ import annotations

import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import blitz_observe as observe
from check_conformance import ROOT, load_json, stable_schema
from measure_surface import schema_catalog

MARKER = "SYNTHETIC_UNEXPORTABLE_VALUE"
META = {
    observe.VERSION_META: observe.VERSION,
    observe.CAPABILITIES_META: {},
    "traceparent": "00-11111111111111111111111111111111-2222222222222222-01",
    "tracestate": MARKER,
    "baggage": MARKER,
    "io.modelcontextprotocol/subscriptionId": MARKER,
}


def request(method: str, **params):
    return {
        "jsonrpc": "2.0",
        "id": MARKER,
        "method": method,
        "params": {"_meta": META, **params},
    }


def record(method: str = "tools/call", reply: dict | None = None, **params) -> dict:
    return observe.build_telemetry_record(
        req_msg=request(method, **params),
        resp_msg=reply
        or {"jsonrpc": "2.0", "id": MARKER, "result": {"resultType": "complete"}},
        session_id=MARKER,
        arm=MARKER,
        transport="streamable-http",
        request_bytes=150,
        response_bytes=200,
        elapsed_ms=2.5,
        approved_tools={MARKER},
    )


class ObservationTests(unittest.TestCase):
    def test_projection_matches_shared_vectors(self) -> None:
        vectors = load_json(ROOT / "conformance/observability/vectors.json")
        for vector in vectors["vectors"]:
            if vector["operation"] == "observability.redact":
                self.assertEqual(
                    observe.redact_attributes(vector["input"]), vector["expected"]
                )
        profile = load_json(ROOT / "spec/2026-07-28/observability.schema.json")
        properties = profile["$defs"]["TelemetryAttributes"]["properties"]
        self.assertEqual(
            observe.ATTRIBUTE_ENUMS,
            {key: frozenset(value["enum"]) for key, value in properties.items()},
        )

    def test_stateless_exchange_drops_all_free_form_values(self) -> None:
        response = {
            "jsonrpc": "2.0",
            "id": MARKER,
            "result": {
                "resultType": "input_required",
                "requestState": MARKER,
                "inputRequests": {
                    "choice": {
                        "method": "elicitation/create",
                        "params": {"message": MARKER},
                    }
                },
                "_meta": META,
            },
        }
        event = record(
            reply=response, name=MARKER, arguments={"text": MARKER}, requestState=MARKER
        )
        self.assertEqual(event["protocolVersion"], observe.VERSION)
        self.assertEqual(event["transport"], "streamable-http")
        self.assertEqual(event["arm"], "other")
        self.assertEqual(event["tool_bucket"], "approved_tool")
        self.assertEqual(event["result_type"], "input_required")
        self.assertFalse(event["is_error"])
        self.assertEqual(event["attributes"]["gen_ai.tool.name"], "other")
        self.assertEqual(event["session_id"], observe.opaque_session_id(MARKER))
        self.assertNotIn(MARKER, json.dumps(event))
        self.assertNotIn(META["traceparent"], json.dumps(event))
        schema_catalog().assert_valid(
            stable_schema("observability", "TelemetryAttributes"), event["attributes"]
        )

        for method in (
            "skills/get",
            "tasks/get",
            "tasks/update",
            "tasks/cancel",
            "subscriptions/listen",
            "server/discover",
        ):
            event = record(method, uri=MARKER, taskId=MARKER)
            self.assertEqual(event["method"], method)
            self.assertNotIn(MARKER, json.dumps(event))
        self.assertEqual(record(MARKER)["method"], "other")
        self.assertEqual(
            record("tools/call", name="summarize")["attributes"]["gen_ai.tool.name"],
            "summarize",
        )

    def test_nonstateless_version_and_application_errors_are_bounded(self) -> None:
        unknown = observe.build_telemetry_record(
            req_msg={
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {"_meta": {observe.VERSION_META: MARKER}},
            },
            resp_msg={"result": {"resultType": MARKER}},
            request_bytes=1,
            response_bytes=1,
            elapsed_ms=0,
        )
        self.assertEqual(unknown["protocolVersion"], "other")
        self.assertEqual(unknown["result_type"], "other")
        for error, expected in (
            (
                {
                    "error": {
                        "code": -32602,
                        "message": MARKER,
                        "data": {"code": MARKER},
                    }
                },
                "invalid_argument",
            ),
            ({"error": {"code": [MARKER], "message": MARKER}}, "other"),
            (
                {
                    "result": {
                        "resultType": "complete",
                        "isError": True,
                        "structuredContent": {"error": {"code": MARKER}},
                    }
                },
                "other",
            ),
        ):
            event = record(reply=error, name=MARKER)
            self.assertEqual(event["error_code"], expected)
            self.assertTrue(event["is_error"])
            self.assertNotIn(MARKER, json.dumps(event))

    def test_sink_rejects_arbitrary_records_and_unowned_files(self) -> None:
        event = record("tasks/get", taskId=MARKER)
        with tempfile.TemporaryDirectory() as directory:
            sink = Path(directory) / "events.jsonl"
            self.assertFalse(
                observe.append_telemetry(sink, {**event, "payload": MARKER})
            )
            self.assertFalse(observe.append_telemetry(sink, {**event, "arm": MARKER}))
            self.assertFalse(
                observe.append_telemetry(sink, {**event, "elapsed_ms": float("nan")})
            )
            self.assertFalse(sink.exists())
            sink.write_text("unowned\n")
            self.assertFalse(observe.append_telemetry(sink, event))
            self.assertEqual(sink.read_text(), "unowned\n")
            owned = Path(directory) / "owned.jsonl"
            self.assertTrue(observe.append_telemetry(owned, event))
            self.assertTrue(observe.append_telemetry(owned, event))
            self.assertEqual(len(owned.read_text().splitlines()), 2)
            self.assertEqual(owned.stat().st_mode & 0o777, 0o600)
            self.assertNotIn(MARKER, owned.read_text())
            self.assertFalse(
                observe.append_telemetry(
                    Path("/dev/null/not-a-directory/events.jsonl"), event
                )
            )

    def test_cross_process_join_requires_shared_local_key(self) -> None:
        with (
            patch.dict(os.environ, {"BLITZ_SESSION_SECRET": ""}),
            self.assertRaises(ValueError),
        ):
            observe.require_shared_join_key()
        # A fresh synthetic random key, never written to the repository.
        with patch.dict(os.environ, {"BLITZ_SESSION_SECRET": os.urandom(32).hex()}):
            observe.require_shared_join_key()
            result = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    "import blitz_observe as b; print(b.opaque_session_id('sample-seed'))",
                ],
                cwd=ROOT / "tools",
                capture_output=True,
                text=True,
                check=True,
                timeout=5,
            )
            self.assertEqual(
                result.stdout.strip(), observe.opaque_session_id("sample-seed")
            )
        self.assertNotEqual(
            observe.opaque_session_id("sample"), observe.opaque_session_id("other")
        )

    def test_stdio_proxies_per_request_metadata_without_handshake(self) -> None:
        # Authored local fixture responds to ordinary stateless requests. It
        # deliberately includes private markers in payloads and trace carrier.
        fixture = r"""
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    p = req.get("params", {})
    if "id" not in req:
        continue
    assert req["jsonrpc"] == "2.0"
    assert p["_meta"]["io.modelcontextprotocol/protocolVersion"] == "2026-07-28"
    tag = {"skills/list":"complete", "tools/call":"input_required", "tasks/get":"task"}[req["method"]]
    result = {"resultType":tag, "fixture":p, "_meta":p["_meta"]}
    sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result})+"\n")
    sys.stdout.flush()
"""
        requests = [
            {**request("skills/list"), "id": 1},
            {**request("tools/call", name=MARKER, arguments={"text": MARKER}), "id": 2},
            {**request("tasks/get", taskId=MARKER), "id": 3},
        ]
        wire = "".join(json.dumps(req) + "\n" for req in requests)
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "observe.jsonl"
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools/blitz_observe.py"),
                    "wrap",
                    "--output",
                    str(output),
                    "--",
                    sys.executable,
                    "-c",
                    fixture,
                ],
                input=wire,
                capture_output=True,
                text=True,
                timeout=10,
                check=True,
            )
            replies = [json.loads(line) for line in result.stdout.splitlines()]
            self.assertEqual([msg["id"] for msg in replies], [1, 2, 3])
            self.assertEqual(
                [msg["result"]["fixture"] for msg in replies],
                [req["params"] for req in requests],
            )
            self.assertEqual(
                replies[0]["result"]["_meta"], META
            )  # trace forwarded unchanged
            telemetry = output.read_text(encoding="utf-8")
            self.assertNotIn(MARKER, telemetry)
            self.assertNotIn(META["traceparent"], telemetry)
            rows = [json.loads(line) for line in telemetry.splitlines()]
            self.assertEqual(
                [row["result_type"] for row in rows],
                ["complete", "input_required", "task"],
            )
            self.assertEqual(len({row["session_id"] for row in rows}), 1)
            self.assertTrue(all(observe.valid_record(row) for row in rows))
            self.assertTrue(
                all(row["protocolVersion"] == observe.VERSION for row in rows)
            )

    def test_bounded_stream_forwarding(self) -> None:
        raw = b"x" * 4096 + b"\n" + b'{"jsonrpc":"2.0","id":1}\n'
        for before in (True, False):
            seen = []
            dest = io.BytesIO()
            observe._stream_lines_bounded(
                io.BytesIO(raw),
                dest,
                lambda *data, seen=seen: seen.append(data),
                max_classify_bytes=64,
                classify_before_forward=before,
            )
            self.assertEqual(dest.getvalue(), raw)
            self.assertEqual(seen[0], (None, 4097, True))
            self.assertEqual(seen[1], (raw[4097:], len(raw) - 4097, False))


if __name__ == "__main__":
    unittest.main()
