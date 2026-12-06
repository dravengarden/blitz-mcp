# Modern MCP engineering with Blitz

## Book outline — eight chapters

**Reader.** Engineers building MCP servers and clients, application owners
moving a typed tool service to stateless HTTP, and evaluators of agent
surfaces. Familiarity with JSON-RPC, JSON Schema and one of TypeScript,
Rust, Go or Python is sufficient. The reader needs neither a model account
nor a particular hosting vendor to complete the local labs.

**Scope.** Released MCP **2026-07-28** plus negotiated official extensions;
an isolated draft **2027-03-30** chapter for experiments. Blitz v2 layers
independent server/client modules on official SDKs. Historical v0.1
CodeAct runtime, wire contracts and measurements stay on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
([v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).

**Thesis.** Make state and policy explicit; give the client only the
instructions and data it needs; measure correctness and total cost without
confusing deterministic byte counts with model effectiveness.

**Running example.** An authored inventory and report service starts as a
read-only regional bulletin. It gains a verified workflow, a linked report,
a stream of stock changes, durable report review and a human display.
The four [reference integrations](../examples/README.md) are independent
runnable versions of those ideas, not a single distributed system or
a production service. Their data, domains and decisions are synthetic.

Read the [canonical chapter list and evidence policy](../knowledge/INDEX.md).
The chapters linked below are the full working manuscript, not placeholder
topics. Commands assume the root checkout and the pinned Nix shell; see
the [Quickstart](../docs/guides/quickstart.md) for prerequisites.

---

## Part I — The stateless data plane

### 1. [Stateless MCP 2026-07-28 architecture & edge scalability](../knowledge/stateless-architecture.md)

- Objective: distinguish stateless protocol from application persistence;
  explain why a session-independent request can be served by a new replica.
- Sections: discovery and exact per-request metadata; HTTP routing
  mirrors and strict stdio; state ownership; scale/admission boundaries;
  protocol round trips versus model requests.
- Figure: stateless gateway, replicas, immutable catalog and optional
  shared stores. Table: placement and recovery of each kind of state.
- Lab: validate the released contract, smoke the TypeScript edge service,
  and draw a two-replica variant. Explain what would survive replica loss.
- Evidence: deterministic discovery vectors and reference integration
  designs; no throughput, cold-start or inference measurements.

### 2. [Skills over MCP (SEP-2640): progressive workflows & integrity](../knowledge/skills-over-mcp.md)

- Objective: publish an instruction workflow independently of a tool
  schema; load only relevant files with a verified manifest.
- Sections: frontmatter and supporting files; list/get/read and optional
  directory read; raw-byte SHA-256; dynamic marker; tenant-filtered views
  and approval invalidation; provider APIs across the four SDKs.
- Figure: verified content flow; worked Skill manifest with file sizes and
  digests.
- Lab: validate the six [self-hosted skills](../docs/skills.md); explore the
  embedded sample workflow and reason about a same-size reference change.
- Evidence: 35 Skills vectors, local provider examples and a synthetic
  descriptor-loading model; no assumed product/harness support.

### 3. [Resources over MCP: URI templates, resource_link overflow & subscriptions/listen](../knowledge/resources-over-mcp.md)

- Objective: provide lossless optional data without automatically
  materializing it for a model; keep caches and streams correctly scoped.
- Sections: RFC 6570 expansion and safe routing; decoded byte bounds;
  private TTL store and compact result; follow-link break-even; SEP-2549;
  filter acknowledgment and subscription correlation/reconnect.
- Figure/table: inline versus link-follow bytes, exact freshness boundary.
- Lab: compare authored overflow sizes, run the Rust report and Go
  inventory smokes, and specify cache invalidation after stream loss.
- Evidence: 30 resource vectors and fixed-clock/byte policy fixtures;
  actual link-follow and model-turn distributions remain unmeasured.

### 4. [Discovery, Server Cards (SEP-2127), Registry & prompt-cache economics](../knowledge/discovery-and-prompt-cache.md)

- Objective: publish truthful discovery metadata without leaking private
  catalogs; make repeated tool selection and prefix measurement predictable.
- Sections: card, AI Catalog, Registry and live discovery roles;
  `Mcp-Method` and `Mcp-Name`; stable tool ordering and schema budget;
  distinction between MCP response caching and provider prompt caching.
- Worked artifacts: synthetic card, catalog and Registry JSON; reconnect
  prefix measurements.
- Lab: run the catalog meter and Registry validator; define a fair
  future comparison of two presentations of the same operations.
- Evidence: authored ordered snapshots and discovery fixtures; no
  provider cache-hit rates, token totals or prices.

---

## Part II — Human work and trust boundaries

### 5. [Stateless human-in-the-loop (MRTR), durable Tasks & MCP Apps](../knowledge/mrtr-tasks-and-apps.md)

- Objective: select the right abstraction for missing input, work that
  outlives an RPC, and a separately displayed human report.
- Sections: Form and URL Mode; authenticated opaque continuation and
  reauthorization; Tasks persistence, polling, updates and cancellation
  races; dual-track UI/resource CSP; independent A2A handoff boundary.
- Figure: task-state transitions; worked input-required response and
  resumed parameters, flat task creation, compact UI summary.
- Lab: run the Rust and Python local smokes; sketch a disconnect,
  completion/cancel race and storage restart timeline.
- Evidence: MRTR/Tasks/UI vectors and synthetic integration decisions;
  not proof of actual human approval, job recovery or renderer security.

### 6. [Supply-chain pinning & auth: SHA-256, OAuth 2.1, RFC 8707, CIMD & DPoP](../knowledge/supply-chain-and-auth.md)

- Objective: distinguish reviewed content, transport identity,
  credential verification and operation-level authorization.
- Sections: trusted lockfile lifecycle, manifest versus file hashes;
  resource metadata, audience/issuer and step-up scopes; stable CIMD
  draft-00 and explicit draft-03 boundary; DPoP binding/signature/replay
  hooks and token exchange; strict schema, annotation and metadata audits.
- Worked artifacts: synthetic exact SHA-256 pins and OAuth metadata;
  defensive response-selection table.
- Lab: run offline checks and language-native security suites; write an
  application trust and reapproval policy without credentials.
- Evidence: 18 structural/behavior security vectors plus separate native
  tests; not a live OAuth or proof-of-possession deployment.

---

## Part III — Evidence and the next boundary

### 7. [Observability (SEP-414), deterministic conformance & multi-paradigm tradeoffs](../knowledge/observation-and-ab-flywheel.md)

- Objective: collect useful bounded observations and make honest,
  workload-specific decisions about presentation.
- Sections: W3C trace carriers versus attributes; independent semantic
  fixtures, replay, real loopback pairs and pinned official referee;
  flat tools, client search, PTC with strict output schemas, Skills,
  optional CodeAct; all-trial usage per verified success; powered A/B
  prerequisites and distinct in-situ session analysis.
- Figure: incremental evidence gates; table of five modeled context costs.
- Lab: run the benchmark, dev replay, interop and offline official
  dry run; prepare an evidence card listing unknowns for each client.
- Evidence: deterministic 220-vector corpus, authored cost model and
  policy vectors. No actual model usage or demonstrated product support
  in the illustrative client matrix. No paid inference labs.

### 8. [Frontier 2027-03-30 preview: out-of-band files, interceptors, events, variants & filesystems](../knowledge/frontier-2027-03-30.md)

- Objective: investigate candidate facilities without allowing draft
  capabilities to enter the released path.
- Sections: explicit language opt-in and proposal versus actual transport;
  CIMD draft-03 and restored optional metadata; file descriptors and
  upload-required state; ordered validator/mutator hooks; poll/stream
  event cursors; per-request variants; revision-conditional virtual
  resources.
- Worked artifacts: a draft upload target and poll result; tables for
  opt-in entrypoints, interceptor ordering and revision checks.
- Lab: run preview vectors and explicitly opted-in interop/sample
  smokes; design a stable-disable regression check and a draft-off
  fallback to ordinary typed tools or resources.
- Evidence: 59 draft vectors and bounded preview demonstrations; proposal
  names and semantics can change. No final future-protocol claim.

---

## Reader's capstone

Propose a deployment for the authored report workflow using only the stable
modules necessary for the workload. Deliver:

1. A request sequence with exact version/capability metadata and app state
   boundaries, no session fallback.
2. A minimal ordered typed catalog, a static verified Skills bundle, and
   resource/overflow/stream policy with explicit sizes, expiry and scope.
3. A form or durable task design specifying human consent, retry and
   cancellation behavior, and separate UI/model outputs where needed.
4. A trust review specifying pins, verification hooks, authorization
   context, redaction and drift handling.
5. An evidence ledger: exact deterministic commands, observed results and
   coverage gaps, one presentation hypothesis, and a proposed future
   controlled evaluation without claiming model results.
6. Optionally, a separate opt-in preview experiment with stable-path
   isolation tests and a clear exit criterion when the proposal changes.

For implementation, use the [language guides](../docs/INDEX.md#language-sdks)
and [module architecture](../docs/guides/architecture.md). For reusable agent
workflows, use the [six self-hosted skills](../docs/skills.md). The primary
sources throughout are the repository's pinned local contracts, test vectors,
SDK implementations and synthetic examples; upstream links in
[spec/README.md](../spec/README.md) identify the corresponding specs and SEPs.
Keep every empirical claim bounded by its recorded sample and tier.
