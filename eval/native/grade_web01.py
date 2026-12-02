"""Check the decision, actual effects, and verification visits independently."""

from collections import Counter
import json
from pathlib import Path

EXPECTED = frozenset({"EX-101", "EX-106", "EX-109"})
FIXTURE = Path(__file__).with_name("cases") / "web01/fixture.json"


def grade(answer):
    for key in ("resolved", "verified"):
        values = answer[key]
        if not isinstance(values, list) or len(values) != len(EXPECTED) or set(values) != EXPECTED:
            return False
    pages = answer["pages"]
    return (isinstance(pages, list) and len(pages) == 3
            and all(type(value) is int for value in pages) and set(pages) == {1, 2, 3})


def effects(observed):
    events = observed["events"]
    attempts = Counter(e["id"] for e in events if e["kind"] == "attempt")
    saves = Counter(e["id"] for e in events if e["kind"] == "saved")
    pages = {e["page"] for e in events if e["kind"] == "page"}
    verified = set()
    for index, event in enumerate(events):
        if event["kind"] != "saved":
            continue
        record = event["id"]
        before = any(e.get("id") == record and e.get("status") == "pending"
                     for e in events[:index] if e["kind"] == "detail")
        reads = sum(e.get("id") == record and e.get("status") == "resolved"
                    for e in events[index + 1:] if e["kind"] == "detail" and e.get("origin") != "action")
        if before and reads >= (1 if event.get("origin") == "action" else 2):  # Automatic redirect plus a separate detail revisit.
            verified.add(record)
    baseline = json.loads(FIXTURE.read_text())
    expected = {r["id"]: dict(r, version=int(r["id"] in EXPECTED),
                            status="resolved" if r["id"] in EXPECTED else r["status"])
                for r in baseline}
    unexpected = sum(count for key, count in attempts.items() if key not in EXPECTED)
    unexpected += sum(e["kind"] == "unexpected_post" for e in events)
    duplicate_attempts = sum(count - 1 for count in attempts.values())
    clean = observed["rows"] == expected and attempts == saves == Counter(EXPECTED)
    return {
        "verified_state": clean and verified == EXPECTED and pages == {1, 2, 3} and not unexpected,
        "attempts": sum(attempts.values()), "saved": sum(saves.values()),
        "unexpected_attempts": unexpected, "duplicate_attempts": duplicate_attempts,
        "pages_visited": len(pages), "verified_revisits": len(verified),
    }
