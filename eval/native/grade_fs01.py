"""Grade one FS-01 JSON response. Run outside the trial sandbox."""

import json
import sys

EXPECTED = {
    "Northstar Supply": (
        60, "agreements/northstar-a1.md", "§2",
        "Legal Operations", "agreements/northstar-base.md", "§7",
    ),
    "Shoreline Logistics": (
        45, "agreements/shoreline-base.md", "§3",
        "Procurement Operations", "agreements/shoreline-a1.md", "§1",
    ),
}
FIELDS = (
    "notice_days", "notice_file", "notice_section",
    "approval_owner", "approval_file", "approval_section",
)
EXCLUDED = {
    ("archive/northstar-a2.md", "draft"),
    ("agreements/shoreline-a2.md", "future_effective_date"),
}


def grade(answer):
    vendors = answer["vendors"]
    exclusions = answer["excluded"]
    if len(vendors) != len(EXPECTED) or len(exclusions) != len(EXCLUDED):
        return False
    actual = {}
    for vendor in vendors:
        if type(vendor["notice_days"]) is not int:
            return False
        actual[vendor["vendor"]] = tuple(vendor[field] for field in FIELDS)
    return actual == EXPECTED and {
        (item["file"], item["reason"]) for item in exclusions
    } == EXCLUDED


def main():
    try:
        success = grade(json.load(sys.stdin))
    except (KeyError, TypeError, ValueError):
        success = False
    print(json.dumps({"verified_success": success}))
    return 0 if success else 1


if __name__ == "__main__":
    raise SystemExit(main())
