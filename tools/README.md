# MCP v2 local verification and evaluation tools

All repository verification uses the pinned Nix shell, exact SDK lockfiles,
and synthetic fixtures. No commercial model, remote MCP endpoint, browser,
login, or real approval is required.

## Cross-language interoperability

```sh
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py --preview
```

The default run builds the four unmodified interop CLIs once (locked Cargo,
npm, Go and uv dependencies), starts each of the four servers on a fresh
loopback Streamable HTTP port and invokes each language's client CLI against
each server. It requires stateless discovery and no HTTP session ID. Every
one of the 16 stable HTTP pairs verifies:

- `server/discover`, ordered and byte-budgeted `tools/list` on independent
  reconnects, and the exact structured echo;
- `resources/list`, read contents and public TTL; overflow returns a
  compact resource link whose subsequent read matches the declared byte count,
  private TTL policy and full original payload;
- SEP-2640 skill catalog/manifest and SHA-256 verification of both demo files
  (including decoded blob contents);
- the synthetic MRTR confirmation through the language client, and durable
  task creation, poll, cooperative cancel acknowledgement and persisted state;
- MCP Apps tool-to-resource binding, closed resource CSP and a compact
  structured result separate from HTML.

Separate server-side wire diagnostics cover cards, the AI catalog, MRTR's
intermediate result and named skills methods. They are not substitutes for
client-pair tests. Both TypeScript SDK 2.4 and Rust rmcp 3.12 currently omit
extension-specific `Mcp-Name` on `skills/get` and
`resources/directory/read` (Python's HTTP server requires it). Those two
HTTP client/server combinations test common SEP-2640 list/manifest/file
integrity; the named calls are tested in the other 14 HTTP pairs and directly
on all four servers with conformant headers. This explicit coverage limit
does not introduce a header-rewriting compatibility proxy.

STDIO smokes use the actual child-command interfaces. TS, Rust and Python can
spawn all four server CLIs; Go's stdio client only self-spawns. Thus 13 pairings
are exercised and the other three are explicitly unsupported. HTTP is never
skipped. STDIO smokes do not claim cross-process task/overflow persistence.

`--preview` additionally runs pinned native experimental conformance tests
in all four languages, plus the four live Go/Python preview pairings: explicit
per-request capability gate, discovery, event list/poll, interceptor list,
virtual revisioned resource operations and metadata-only upload planning.
The preview CLIs project draft extensions over released SDK transport; this
is **not** a claim of live `2027-03-30` wire transport for all SDKs. TS/Rust
CLIs are stable-only and their draft APIs are checked in native tests. The Go
client projects upload-required state but not the full target list; full
targets are verified on each preview server's wire and by the Python clients.
No upload URL is followed. Variants and other draft details are covered by
the explicitly opted-in native vectors.

The JSON report is machine-readable, with fixed language and check ordering,
bounded diagnostics, no time/port/URI/task ID or response contents, explicit
coverage limits and an overall `ok`. Any failed required check, build, or
supported pairing makes the command non-zero. Processes have finite deadlines
and are stopped/reaped even on failure. No fallbacks to legacy initialize or
remote transports are used.

## Official conformance referee

```sh
python3 tools/run_official_conformance.py --dry-run
python3 tools/run_official_conformance.py --server rust --scenario server-stateless --dry-run
# Run explicitly when the official suite is wanted; keep artifacts outside git.
tools/ci_official_conformance.sh --server ts --output-dir /tmp/blitz-official
tools/ci_official_conformance.sh --server all --scenario server-stateless --output-dir /tmp/blitz-stateless
```

The [upstream conformance referee](https://github.com/modelcontextprotocol/conformance)
is pinned at `@modelcontextprotocol/conformance@0.2.0-alpha.12` in
`official-conformance/package-lock.json`. Its alpha-numbered tooling release
contains the frozen **released** `2026-07-28` requirement set; the wrapper
never enables a draft wire profile. By default it invokes
`server --url <loopback>/mcp --requirements 2026-07-28`. A single named
scenario is selected with `--scenario` and the released `--spec-version`.
Dry runs are offline: they neither install nor start any process or create
output files. Real runs prepare the pinned referee and the selected local
servers, wait for stateless readiness, run with a finite timeout, retain
upstream artifacts per language when an output directory is supplied, and
propagate non-zero exit verdicts. No expected-failure baseline hides failures.

The shared Blitz synthetic interop fixture is not upstream's
everything-server. The wrapper is integration plumbing, not a certification
that every official scenario is implemented. The development gate exercises
the wrapper with offline tests and dry runs, not the entire upstream suite.

## Observation and local A/B

```sh
python3 tools/blitz_observe.py wrap --output /tmp/blitz-observe-events.jsonl -- <stdio-server-command>
python3 tools/parse_transcripts.py parse --client codex <local-jsonl>
python3 -m unittest discover -s tools -p 'test_*.py' -v
```

The stdio observer forwards stateless newline-delimited JSON-RPC bytes
unchanged (including W3C trace metadata), does not perform a handshake, and
correlates individual requests in a bounded in-flight map. HTTP integrations
can call `build_telemetry_record(..., transport="streamable-http")` on an
already completed exchange; it does not make HTTP requests. A v2 event
records only the bounded semantic-convention attributes from
`spec/2026-07-28/observability.schema.json`, transport, protocol/version
category, result type, error category, arm, and numeric measurements. Unknown
values collapse to fixed categories. Neither arguments, results, metadata,
trace/request/task/subscription identifiers, resource names, error strings,
nor continuation state are emitted. Configured approved tool names become
an `approved_tool` local bucket rather than additional metric dimensions.
Serialized events are validated again at the sink, exported via a bounded
non-blocking queue and written only to observer-owned regular files. Large
wire lines still forward without unbounded observation buffering.

The separate local `session_id` is an optional A/B correlation pseudonym,
not an MCP session identifier or metric attribute. A random process key is
used for unjoined observations; supply the same securely generated local
`BLITZ_SESSION_SECRET` environment value to observer, parser and enrollment
when joining across processes. Explicit CLI session seeds and persisted A/B
enrollments require that key: otherwise independent random pseudonyms would
silently break reconnect assignment. Re-enroll historical v1 experiments
under a new study rather than mixing pseudonym schemes. Do not commit the
key, telemetry, enrollment files, raw transcripts or real measurements.
Byte counts and durations disclose sizes/timings, not their contents.

`decision_rule_ab_v1.py`, `decision_rule_insitu_v1.py`, `insitu_ab.py`
and `parse_transcripts.py` remain local analysis tools. Authored numeric
policy vectors are now under `eval/datasets/decision-rules/`, instead of
the retired v0.1 wire spec. No live A/B workloads are executed by CI.

See [benchmarks](../benchmarks/README.md) for deterministic tool-catalog
budgets, context comparisons and cache fixtures, and [eval](../eval/README.md)
for offline replay and statistical simulation.
