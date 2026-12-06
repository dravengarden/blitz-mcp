#!/usr/bin/env python3
"""Validate knowledge/ epistemic frontmatter, skill tool refs, and public-repo hygiene.

Usage: python3 tools/check_knowledge.py   (standard library only, exit 1 on failure)
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KNOWLEDGE_DIR = ROOT / "knowledge"
SKILLS_DIR = ROOT / "skills"

REQUIRED_KNOWLEDGE_KEYS = (
    "id",
    "title",
    "direction",
    "confidence",
    "sources",
    "model_and_client",
    "workload_scope",
    "sample_size",
    "order_and_cache_control",
    "promotion_criteria",
)
VALID_DIRECTIONS = {"pattern", "anti-pattern", "decision-guide"}
VALID_CONFIDENCES = {"hypothesis", "provisional", "validated"}

# Patterns that must NEVER appear in published public-repo artifacts.
# Built via concatenation so this scanner file does not trip over its own literals.
FORBIDDEN_PATTERNS: list[tuple[str, re.Pattern[str]]] = [
    ("private_key_block", re.compile(r"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----")),
    ("aws_access_key", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("github_pat", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{24,}\b")),
    ("openai_key", re.compile(r"\bsk-[A-Za-z0-9]{24,}\b")),
    ("private_control_plane", re.compile(r"\b(?:" + "cow" + "boy|" + "colu" + "mbus|" + "storm" + "bird)\b", re.IGNORECASE)),
    ("private_research_repo", re.compile(r"\b(?:" + "black" + "pearl|" + "car" + "rack|" + "cor" + "sair|" + "car" + "dea)\b", re.IGNORECASE)),
    ("private_host_fqdn", re.compile(r"\b(?:" + "ha" + "wk|" + "fal" + "con|" + "spar" + r"row)\.[a-z0-9-]+\.[a-z]{2,}\b", re.IGNORECASE)),
]

# Files/paths scanned for public-repo hygiene (covers all published docs, knowledge, skills, and evals).
SCAN_ROOTS = [
    ROOT / "knowledge",
    ROOT / "skills",
    ROOT / "docs",
    ROOT / "eval",
    ROOT / "benchmarks",
    ROOT / "tools",
    ROOT / "README.md",
]
SCAN_EXTS = {".md", ".json", ".jsonl", ".py", ".txt", ".yml", ".yaml", ".toml"}
SCAN_SKIP_DIRS = {"node_modules", ".upstream", "__pycache__"}


def parse_frontmatter(text: str) -> dict[str, object] | None:
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return None
    end_idx = None
    for i in range(1, len(lines)):
        if lines[i].strip() == "---":
            end_idx = i
            break
    if end_idx is None:
        return None
    data: dict[str, object] = {}
    current_list_key: str | None = None
    for raw in lines[1:end_idx]:
        if not raw.strip() or raw.strip().startswith("#"):
            continue
        if raw.startswith("  - ") or raw.startswith("- "):
            if current_list_key is None:
                return None
            item = raw.split("- ", 1)[1].strip().strip('"').strip("'")
            lst = data.setdefault(current_list_key, [])
            assert isinstance(lst, list)
            lst.append(item)
            continue
        if ":" not in raw:
            return None
        key, val = raw.split(":", 1)
        key = key.strip()
        val = val.strip()
        if not val:
            data[key] = []
            current_list_key = key
        else:
            current_list_key = None
            data[key] = val.strip('"').strip("'")
    return data


def check_knowledge(failures: list[str]) -> int:
    index_path = KNOWLEDGE_DIR / "INDEX.md"
    if not index_path.is_file():
        failures.append("knowledge/INDEX.md is missing")
        return 0
    index_text = index_path.read_text(encoding="utf-8")
    entries = sorted(p for p in KNOWLEDGE_DIR.glob("*.md") if p.name != "INDEX.md")
    if not entries:
        failures.append("knowledge/ contains no entries")
        return 0
    for path in entries:
        rel = path.relative_to(ROOT)
        if path.name not in index_text:
            failures.append(f"knowledge/INDEX.md does not list {path.name}")
        fm = parse_frontmatter(path.read_text(encoding="utf-8"))
        if fm is None:
            failures.append(f"{rel}: missing or invalid YAML frontmatter")
            continue
        for key in REQUIRED_KNOWLEDGE_KEYS:
            val = fm.get(key)
            if val is None or val == "" or val == []:
                failures.append(f"{rel}: missing required frontmatter key {key!r}")
        if fm.get("direction") not in VALID_DIRECTIONS:
            failures.append(f"{rel}: invalid direction {fm.get('direction')!r}")
        conf = fm.get("confidence")
        if conf not in VALID_CONFIDENCES:
            failures.append(f"{rel}: invalid confidence {conf!r}")
        if conf == "validated":
            sources = fm.get("sources") or []
            assert isinstance(sources, list)
            if not any("decision_rule_ab_v1" in str(s) or "powered" in str(s) for s in sources):
                failures.append(
                    f"{rel}: confidence='validated' requires a powered A/B evidence source"
                )
        sources = fm.get("sources")
        if isinstance(sources, list):
            for src in sources:
                s = str(src)
                if s.startswith(("http://", "https://")):
                    continue
                if not (ROOT / s).exists():
                    failures.append(f"{rel}: broken local source path {s!r}")
    return len(entries)


def check_skills(failures: list[str]) -> int:
    skill_files = sorted(SKILLS_DIR.glob("*/SKILL.md"))
    if not skill_files:
        failures.append("skills/ contains no SKILL.md files")
        return 0
    path_ref = re.compile(r"\b((?:tools|eval|knowledge|spec)/[A-Za-z0-9_./-]+\.(?:py|md|json))\b")
    for path in skill_files:
        rel = path.relative_to(ROOT)
        text = path.read_text(encoding="utf-8")
        fm = parse_frontmatter(text)
        if fm is None:
            failures.append(f"{rel}: missing YAML frontmatter")
        else:
            if fm.get("name") != path.parent.name:
                failures.append(
                    f"{rel}: frontmatter name {fm.get('name')!r} != directory {path.parent.name!r}"
                )
            if not fm.get("description"):
                failures.append(f"{rel}: missing description")
        for match in path_ref.finditer(text):
            ref = match.group(1)
            if not (ROOT / ref).exists():
                failures.append(f"{rel}: references non-existent repo path {ref!r}")
    return len(skill_files)


def _redact_path(rel_str: str) -> str:
    """Redact any forbidden identifier appearing in a file path before printing to logs."""
    redacted = rel_str
    for _, regex in FORBIDDEN_PATTERNS:
        redacted = regex.sub("[REDACTED]", redacted)
    return redacted


def check_hygiene(failures: list[str]) -> int:
    scanned = 0
    files: list[Path] = []
    for target in SCAN_ROOTS:
        if target.is_file():
            files.append(target)
        elif target.is_dir():
            for p in sorted(target.rglob("*")):
                if any(part in SCAN_SKIP_DIRS for part in p.parts):
                    continue
                if p.is_file() and not p.is_symlink():
                    files.append(p)
    for path in files:
        scanned += 1
        rel_str = path.relative_to(ROOT).as_posix()
        safe_rel = _redact_path(rel_str)
        # Check filename/path itself for forbidden identifiers.
        for label, regex in FORBIDDEN_PATTERNS:
            if regex.search(rel_str):
                failures.append(f"{safe_rel}: path hygiene violation ({label}) [REDACTED]")
        raw = path.read_bytes()
        if b"\x00" in raw:
            failures.append(f"{safe_rel}: unexpected binary artifact in published scan root")
            continue
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            failures.append(f"{safe_rel}: non-UTF-8 artifact in published scan root")
            continue
        for label, regex in FORBIDDEN_PATTERNS:
            m = regex.search(text)
            if m:
                # Never echo matched secrets/identifiers verbatim into CI logs.
                line_no = text.count("\n", 0, m.start()) + 1
                failures.append(f"{safe_rel}:{line_no}: hygiene violation ({label}) [REDACTED]")
    return scanned


def main() -> int:
    failures: list[str] = []
    n_knowledge = check_knowledge(failures)
    n_skills = check_skills(failures)
    n_scanned = check_hygiene(failures)
    print(f"knowledge entries: {n_knowledge}")
    print(f"skills checked: {n_skills}")
    print(f"hygiene files scanned: {n_scanned}")
    for msg in failures:
        print(f"FAIL {_redact_path(msg)}")
    print("ok" if not failures else f"{len(failures)} failure(s)")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
