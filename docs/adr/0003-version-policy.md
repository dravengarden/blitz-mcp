# ADR 0003: Aggressive version tracking behind explicit opt-in

Status: historical (accepted for v0.1 on 2026-11-30; refined for v2 by
[ADR 0007](0007-evidence-and-preview-gates.md)).

The earlier version policy required exact dependency pins and a
separate `next` channel plus explicit preview selection. The original
record is preserved on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/adr/0003-version-policy.md)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).

V2 retains explicit opt-in and pins the released default to
2026-07-28, without older lifecycle fallbacks. Isolated 2027-03-30
projection APIs are not a claim of a finalized future protocol.
Current gates are deterministic native, conformance, interop and
example verification; paid live inference is not part of the
build. See [roadmap](../roadmap.md).
