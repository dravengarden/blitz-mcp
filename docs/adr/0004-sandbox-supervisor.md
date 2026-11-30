# ADR 0004: Independent supervisor owns program lifecycle

Status: accepted (2026-11-30)

## Context

Engine-level CPU limits are not reliable, and a core crash must not leave an
untracked program running or let a late result be released.

## Decision

A small independent supervisor has sole launch authority. It creates a
per-run cgroup inside a fenced per-instance subtree, records an absolute
monotonic deadline before launching anything, serializes launch with
closure, enforces wall time even while the core is down, and records exactly
one terminal verdict after verifying the group recursively empty. Output is
released only on `completed` recorded before the deadline. Reaping is bound to
a non-reusable instance identity and cgroup handle.

## Consequences

Linux with cgroup v2 delegation is required for production. Other platforms
run only in an explicitly unsafe development mode.
