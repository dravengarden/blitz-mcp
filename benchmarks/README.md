# Deterministic zero-token benchmarks

Run in the repository's pinned Nix shell:

```sh
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
```

The harness uses only checked-in, authored synthetic data. There are **zero
model calls and zero actual model tokens**. The numbers are reproducible
measurements of canonical compact UTF-8 JSON and an explicitly hypothetical
conversion of four bytes per token (rounded up). They are not provider token
counts, latency, success-rate estimates, prices, or evidence of any particular
client's behavior.

## Five presentation models

All arms answer the same report question, use the same two typed backend
calls and results, and produce the same checked summary. Each arm measures
the bytes of a common abstract context containing a question/prefix and
interaction events (including final answer). The prefix and event components
are also counted separately; their sum omits the enclosing JSON overhead.
Backend results are measured independently from model-visible context.

| Arm | Model-visible data in the model |
| --- | --- |
| Flat tools | Complete ordered catalog, ordinary calls and full results |
| Client tool search | Search descriptor, query, selected loaded descriptors, ordinary calls and full results; the provider-submitted catalog with `defer_loading` is counted separately |
| Client PTC | Full catalog with recursively closed `outputSchema` objects and a deterministic programmatic reduction plan; only the reduced result is model-visible |
| Skills over MCP | Skill index/manifest, lazy entrypoint and selected tool descriptors, ordinary calls and results |
| Optional CodeAct | Compact read-only workflow runner and selected API descriptions, declarative plan and reduced result; enabled with `--codeact` |

These are explicit cost-model assumptions, not changes to MCP or simulations of
a provider's tokenizer/API. PTC and CodeAct never run generated code. The
comparison is scoped to this workload, catalog size, result shape and modeled
loading policy. It cannot establish that any arm wins in another workload.

## Overflow and cache

The threshold is applied to the complete canonical `tools/call` result;
equality remains inline. Above threshold, the model receives a compact
`resource_link` and byte-count summary. We separately count the potential
model-visible cost of following the link (request plus resource result), which
can exceed inline cost. The full payload is not lost or assumed free.

The two authored `tools/list` snapshots represent reconnects with distinct
JSON-RPC IDs and object-member order. `measure_surface.py` checks the exact
inclusive input/output-schema byte budget, ordered catalog and canonical tool
prefix hash without sorting the tool array, plus equality of `ttlMs` and
`cacheScope`. Fixed synthetic clock cases test public/private authorization
scope and the expiry boundary. Stable JSON prefixes and response-cache hits
are not evidence of a provider prompt-cache hit or cross-tenant access.

The live four-language runner independently repeats `tools/list` on separate
client invocations against each running server.

## Client capability and behavior matrix

[client-matrix.schema.json](client-matrix.schema.json) requires exactly one
row for Claude Code, Codex, Antigravity, VS Code Copilot and Cursor. Capabilities
cover transports, search, PTC, strict outputs, official extensions and explicit
preview; behaviors cover loading, structured output, link fetch, ordering,
cache scope, MRTR and task polling. Values are closed enums; every capability
and behavior is explicitly `unknown` in the public fixture. Tests exercise
hypothetical supported, unsupported and opt-in values and reject duplicates,
missing clients, free-form fields and unconditional draft capability.

The fixture's provenance and evidence-kind fields are mandatory: it is
**illustrative, not observed**. Do not replace it with real product metrics
or use it to claim measured capabilities. Maintain an independently
preregistered, reviewed evidence record for any future live study.
