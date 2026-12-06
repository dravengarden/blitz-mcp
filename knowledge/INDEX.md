# Blitz MCP v2 knowledge base

## Modern MCP: predictable contracts, selective context, explicit state

Eight chapters develop a stateless MCP service from a small typed catalog
to a resource- and skill-aware application with human input, durable tasks,
integrity policy and bounded observability. The released baseline is
**2026-07-28**; Chapter 8 is explicitly experimental **2027-03-30**.
The four language libraries compose with the official SDKs; this is not
a new wire protocol or a mandatory CodeAct surface.

Read in order, or use the [book outline](../book/OUTLINE.md) as a curriculum.
[Spec](../spec/README.md) defines the common Blitz subset and links the
upstream specifications. [Conformance](../conformance/README.md) explains
what the fixtures actually validate. Each chapter contains a design
procedure or worked example, runnable local verification, and limitations.

## Chapters

| Chapter | Entry | Direction / evidence tier |
| --- | --- | --- |
| 1 | [Stateless MCP 2026-07-28 architecture and edge scalability](stateless-architecture.md) | decision-guide / provisional |
| 2 | [Skills over MCP (SEP-2640): progressive workflows and integrity](skills-over-mcp.md) | pattern / provisional |
| 3 | [Resources over MCP: URI templates, resource_link overflow and subscriptions/listen](resources-over-mcp.md) | pattern / provisional |
| 4 | [Discovery, Server Cards (SEP-2127), Registry and prompt-cache economics](discovery-and-prompt-cache.md) | pattern / provisional |
| 5 | [Stateless human-in-the-loop (MRTR), durable Tasks and MCP Apps](mrtr-tasks-and-apps.md) | decision-guide / provisional |
| 6 | [Supply-chain pinning and auth: SHA-256, OAuth 2.1, RFC 8707, CIMD and DPoP](supply-chain-and-auth.md) | decision-guide / provisional |
| 7 | [Observability (SEP-414), deterministic conformance and multi-paradigm tradeoffs](observation-and-ab-flywheel.md) | decision-guide / provisional |
| 8 | [Frontier 2027-03-30 preview: out-of-band files, interceptors, events, variants and filesystems](frontier-2027-03-30.md) | decision-guide / hypothesis |

## Evidence discipline

Direction (`pattern`, `anti-pattern` or `decision-guide`) is independent
of confidence. The tier describes the *recommendation*, not whether the
underlying normative protocol field exists.

| Tier | Meaning | Promotion |
| --- | --- | --- |
| `hypothesis` | Mechanism, draft projection or untested design expectation | Scoped contract/behavior checks and controlled evidence for the intended workload |
| `provisional` | Deterministic contracts, synthetic replay/byte measurements, or a scoped empirical finding without powered confirmation | Preregistered powered paired A/B with independent task families, randomized order, verified cache control, safety monitor and `decision_rule_ab_v1` verdict `go` |
| `validated` | A specific empirical claim backed by an actual powered paired A/B source meeting that gate | Re-evaluate after workload, protocol, model, client or policy changes |

No chapter claims validated model savings. The conformance counts and
benchmark byte counts are from authored fixtures, not inference runs.
A schema, test function or policy vector is not powered evidence. The
client capability matrix is illustrative; untested cells are unknown.
No paid live-LLM benchmark is part of v2 verification.

Every entry gives its source paths, model/client context, scope, sample
size, order/cache control and promotion criteria. Validate metadata, local
sources and public-repo hygiene, and independently validate the Skills
collection and shared contract from the root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
```

Use the [distillation skill](../skills/blitz-distill/SKILL.md) to turn
reviewed deterministic evidence into updates, never real transcripts or
private data.

## Historical v0.1 entries

The former CodeAct surface-selection, turn-tax, schema/example and
anti-pattern notes referenced retired v0.1 native experiments and
specific runtime APIs. They are not v2 evidence. Their original versions,
along with the previous discovery and observation notes, remain on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1/knowledge)
(the archived [v0.1.1 tag](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1/knowledge)).
For current decisions, use Chapters 4, 6 and 7 rather than porting their
historical empirical numbers or tool-count thresholds.
