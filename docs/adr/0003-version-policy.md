# ADR 0003: Aggressive version tracking behind explicit opt-in

Status: accepted (2026-11-30)

## Context

The project targets the newest MCP revision, draft features, extensions and
SDK prereleases, while downstream users need predictable installs.

## Decision

`main` (default branch and default install) tracks the latest released spec
and SDK releases. `next` tracks drafts, prereleases, conformance alphas and
experimental extensions and is reached only by explicit branch selection plus
a `preview` feature flag. Dependencies are pinned exactly. Automated upgrade
merges stay frozen until the L2/L3 eval runners exist; afterwards they require
L0–L2 plus a capped L3 smoke run, and releases require the powered gate.

## Consequences

Early adopters get the newest protocol quickly by opting in; ordinary users
never receive preview behavior implicitly.
