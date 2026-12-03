"""Check the P0 spec: JSON validity, resident surface budget, vectors.

Usage: python3 tools/check_spec.py   (standard library only, exit 1 on failure)
"""

from __future__ import annotations

import base64
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import blitz_ref  # noqa: E402
import decision_rule  # noqa: E402
import decision_rule_ab_v1  # noqa: E402
import decision_rule_insitu_v1  # noqa: E402

RESIDENT_BUDGET_BYTES = 4096
DESCRIPTION_MAX = 160
failures: list[str] = []


def fail(message: str) -> None:
    failures.append(message)


def load(path: pathlib.Path):
    def pairs(items):
        keys = [k for k, _ in items]
        if len(keys) != len(set(keys)):
            raise ValueError("duplicate key")
        return dict(items)

    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=pairs)


def check_json() -> dict[pathlib.Path, object]:
    docs = {}
    for path in sorted((ROOT / "spec").rglob("*.json")):
        try:
            docs[path] = load(path)
        except ValueError as error:
            fail(f"{path.relative_to(ROOT)}: {error}")
    return docs


def check_tools() -> None:
    tools = [load(ROOT / "spec" / "tools" / f"{n}.json") for n in ("status", "read", "execute")]
    resident = sum(len(json.dumps(t, separators=(",", ":"), ensure_ascii=False).encode()) for t in tools)
    print(f"resident surface: {resident} bytes (budget {RESIDENT_BUDGET_BYTES})")
    if resident > RESIDENT_BUDGET_BYTES:
        fail(f"resident surface {resident} bytes exceeds {RESIDENT_BUDGET_BYTES}")
    for tool in tools:
        if len(tool["description"]) > DESCRIPTION_MAX:
            fail(f"tool {tool['name']}: description longer than {DESCRIPTION_MAX}")


def check_errors() -> None:
    codes = [c["code"] for c in load(ROOT / "spec" / "errors.json")["codes"]]
    if len(codes) != len(set(codes)):
        fail("errors.json: duplicate codes")


def check_packaged_spec() -> None:
    pairs = [
        ("spec/tools/status.json", "crates/blitz-server/spec/status.json"),
        ("spec/tools/read.json", "crates/blitz-server/spec/read.json"),
        ("spec/tools/execute.json", "crates/blitz-server/spec/execute.json"),
        ("spec/tools/receipt.json", "crates/blitz-server/spec/receipt.json"),
        ("spec/errors.json", "crates/blitz-server/spec/errors.json"),
    ]
    for canonical, packaged in pairs:
        if (ROOT / canonical).read_bytes() != (ROOT / packaged).read_bytes():
            fail(f"{packaged}: drifted from {canonical}")


def check_encoding() -> None:
    doc = load(ROOT / "spec" / "vectors" / "encoding" / "v1.json")
    numeric = doc["numeric"]
    for vector in doc["vectors"]:
        raw = base64.b64decode(vector["raw_base64"]) if "raw_base64" in vector else vector["raw"].encode()
        try:
            args = blitz_ref.ingest(raw, numeric)
            got = ("accept", blitz_ref.digest(vector["operation"], args))
        except blitz_ref.Reject as error:
            got = ("reject", error.code)
        want = (vector["expect"], vector.get("digest") or vector.get("reason"))
        if got != want:
            fail(f"encoding/{vector['id']}: expected {want}, got {got}")
    print(f"encoding vectors: {len(doc['vectors'])}")


def check_decision() -> None:
    doc = load(ROOT / "spec" / "vectors" / "decision" / "v1.json")
    for vector in doc["vectors"]:
        got = decision_rule.overall(vector["cells"], doc["params"], vector["final_look"])
        if got != vector["expect"]:
            fail(f"decision/{vector['id']}: expected {vector['expect']}, got {got}")
    print(f"decision vectors: {len(doc['vectors'])}")

    ab_doc = load(ROOT / "spec" / "vectors" / "decision" / "ab_v1.json")
    for vector in ab_doc["vectors"]:
        got = decision_rule_ab_v1.evaluate(vector["experiment"], ab_doc["params"])["decision"]
        if got != vector["expect"]:
            fail(f"decision_ab_v1/{vector['id']}: expected {vector['expect']}, got {got}")
    print(f"decision_ab_v1 vectors: {len(ab_doc['vectors'])}")

    insitu_doc = load(ROOT / "spec" / "vectors" / "decision" / "insitu_v1.json")
    for vector in insitu_doc["vectors"]:
        got = decision_rule_insitu_v1.evaluate(vector["experiment"], insitu_doc["params"])["decision"]
        if got != vector["expect"]:
            fail(f"decision_insitu_v1/{vector['id']}: expected {vector['expect']}, got {got}")
    print(f"decision_insitu_v1 vectors: {len(insitu_doc['vectors'])}")


def main() -> int:
    docs = check_json()
    print(f"json documents: {len(docs)}")
    check_tools()
    check_errors()
    check_packaged_spec()
    check_encoding()
    check_decision()
    for message in failures:
        print(f"FAIL {message}")
    print("ok" if not failures else f"{len(failures)} failure(s)")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
