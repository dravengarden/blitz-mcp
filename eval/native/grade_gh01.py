"""Deterministic grader for the independent GH-01 release investigation."""

APP = "540b24e4b7038e396994d186ce0d1eabb927d561"
DEP = "d2c27be43f3462a669a8ef0deb81b996425c0228"
VALUES = {
    "run_id": 6200, "attempt": 1, "job_id": 9001, "app_pr": 81,
    "app_sha": APP, "dependency_pr": 42, "dependency_sha": DEP,
    "root_cause_id": "SCHEMA_REQUIRED_REGION",
}
EVIDENCE = {
    ("northstar/relay", "run", 6200), ("northstar/relay", "job", 9001),
    ("northstar/relay", "pr", 81), ("northstar/relay", "commit", APP),
    ("northstar/schema", "pr", 42), ("northstar/schema", "commit", DEP),
}


def grade(answer):
    if any(type(answer[key]) is not type(value) or answer[key] != value
           for key, value in VALUES.items()):
        return False
    evidence = answer["evidence"]
    return len(evidence) == len(EVIDENCE) and all(
        type(item["id"]) is (str if item["kind"] == "commit" else int)
        for item in evidence
    ) and {(item["repo"], item["kind"], item["id"]) for item in evidence} == EVIDENCE
