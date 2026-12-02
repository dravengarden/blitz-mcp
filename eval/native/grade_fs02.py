"""Score the synthetic release readiness audit from independently fixed answers."""

ITEMS = {
    "R12": (20, "Platform Operations", "ready", "approved", "policy/orchard.md",
            {"changes/c03.md", "changes/c09.md"}, "decisions/d05.md"),
    "R37": (36, "Service Reliability", "blocked", "approval_revoked", "policy/seacliff.md",
            {"changes/c21.md"}, "decisions/d80.md"),
    "R88": (8, "Database Reliability", "blocked", "wrong_approver", "policy/pinegate.md",
            {"changes/c42.md"}, "decisions/d41.md"),
}
EXCLUDED = {
    ("changes/c08.md", "draft"),
    ("changes/c17.md", "superseded"),
    ("changes/c19.md", "wrong_scope"),
    ("changes/c90.md", "future_effective"),
    ("decisions/d04.md", "stale_change"),
    ("decisions/d11.md", "after_cutoff"),
    ("decisions/d22.md", "superseded"),
}


def grade(answer):
    items = answer["items"]
    excluded = answer["excluded"]
    if len(items) != len(ITEMS) or len(excluded) != len(EXCLUDED):
        return False
    actual = {}
    for item in items:
        changes = item["changes"]
        if (type(item["window_hours"]) is not int or not isinstance(changes, list)
                or len(set(changes)) != len(changes)):
            return False
        actual[item["id"]] = (
            item["window_hours"], item["owner"], item["status"], item["reason"],
            item["baseline"], set(changes), item["decision"],
        )
    return actual == ITEMS and {(item["file"], item["reason"]) for item in excluded} == EXCLUDED
