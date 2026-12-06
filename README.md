<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg" />
  <img alt="Blitz MCP" src="assets/logo-light.svg" width="480" />
</picture>

<p>
  <strong>Composable, evidence-driven server and client libraries for modern stateless Model Context Protocol.</strong>
</p>

<p>
  <a href="https://dravengarden.github.io/blitz-mcp/"><strong>Website</strong></a> ·
  <a href="docs/guides/quickstart.md"><strong>Quickstart</strong></a> ·
  <a href="docs/INDEX.md"><strong>Documentation</strong></a> ·
  <a href="book/OUTLINE.md"><strong>Book</strong></a> ·
  <a href="docs/skills.md"><strong>Agent Skills</strong></a>
</p>

<p>
  <a href="https://github.com/dravengarden/blitz-mcp/actions/workflows/ci.yml"><img src="https://github.com/dravengarden/blitz-mcp/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/MCP-2026--07--28-0ea5e9" alt="MCP 2026-07-28" />
  <img src="https://img.shields.io/badge/preview-2027--03--30-f59e0b" alt="Opt-in preview 2027-03-30" />
</p>

</div>

---

## What is Blitz MCP v2?

Blitz is a set of independent server and client building blocks on top of
the official [MCP](https://modelcontextprotocol.io) SDKs for **TypeScript,
Rust, Go and Python**. The default profile is the released **2026-07-28**
stateless core plus explicitly negotiated extensions. Design a typed
application tool, publish a verified workflow, serve large data lazily,
request human input, persist a task or render a compact model summary
alongside an interactive human view. Adopt only the modules you need.

- **Zero SDK forks and no proprietary wire protocol.** Use ordinary MCP
  tools, resources, `server/discover` and standard extension methods.
  Every request identifies its version and client capabilities.
- **Stateless by default.** No compatibility `initialize` handshake,
  `Mcp-Session-Id` or legacy HTTP+SSE fallback. Application state lives in
  explicit providers, caches, continuation tokens or task stores.
- **Selective context.** Small typed schemas and deterministic catalogs;
  SEP-2640 Skills with verified lazy reads; large-output overflow through
  `resource_link`; bounded URI templates and cache-aware subscriptions.
- **Trust and correctness.** SHA-256 catalog/manifest pins, OAuth 2.1
  resource-server policy and host verification hooks, bounded telemetry,
  negative as well as positive conformance fixtures.
- **Evidence before optimization.** Shared JSON Schema contracts,
  four-language interoperability, real loopback examples and deterministic
  zero-model-token comparisons. No universal claim that one tool
  presentation is cheaper or more accurate.

> **Version boundary:** This README describes the v2 source and verification
> workflow, not an announcement of registry publication. The v0.1 CodeAct
> runtime, sandbox, write/receipt protocol and old documentation are
> preserved on [release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
> (tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
> Existing v0.1 consumers can remain pinned there. See the
> [migration guide](docs/guides/surface-and-migration.md) for the breaking
> architectural change.

## Get started locally

Use a checkout of the v2 source and its pinned Nix development shell.
From the root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py

# Real TypeScript edge server and client, using synthetic data:
nix develop --no-update-lock-file -c examples/ts-edge-skills-resources/smoke.sh
```

The smoke runner builds with locked dependencies and exercises a local
HTTP host; no model account, login, cloud service or real credential is
needed. All four integrations use loopback or authored data; do not
expose their unauthenticated fixtures to an untrusted network.

| Language | Official SDK pin | Blitz source / API |
| --- | --- | --- |
| TypeScript (Node 24+) | `@modelcontextprotocol/server@2.4.0`, `@modelcontextprotocol/client@2.4.0` | [blitz-mcp](packages/ts/README.md), ESM typed subpath exports; Zod 4.6.7 |
| Rust (2024 edition, 1.99.1) | `rmcp = "=3.12.1"` | [blitz-mcp](crates/blitz-mcp/README.md) facade and independent domain crates, Tower layers |
| Go (1.25+) | `github.com/modelcontextprotocol/go-sdk@v1.9.0` | [sdk/go](sdk/go/README.md), domain packages and typed handlers |
| Python (3.12+) | `mcp==2.3.0` | [blitz-mcp / blitz_mcp](packages/python/README.md), async-first typed modules; Pydantic 2 and AnyIO |

Package metadata for Rust, npm and Python uses v2.0.0 in this source tree.
Use the local SDK guides and exact lockfiles while integrating; see the
[packaging guide](docs/guides/packaging-and-releases.md) for release
readiness and Go module versioning. The [Quickstart](docs/guides/quickstart.md)
covers setup and a working integration in every language.

## Compose the modules you need

| Module | What it adds |
| --- | --- |
| `protocol` / core | Pinned stateless request/result profile, validated IDs and SDK adapters |
| `skills` | SEP-2640 directory, embedded and dynamic sources; list/get, file/directory reads, complete static manifests and approval invalidation |
| `resources` | RFC 6570 routing, byte/scheme/root guards, TTL overflow stores, SEP-2549 cache hints and filtered `subscriptions/listen` |
| `discovery` | Runtime negotiation, SEP-2127 Server Card, AI Catalog and Registry `server.json`, ordered tool catalogs, HTTP routing mirrors |
| `mrtr` | SEP-2322 Form/URL elicitation in `input_required`, authenticated continuation state |
| `tasks` | SEP-2663 `io.modelcontextprotocol/tasks`, Memory/SQLite records, poll/update and cooperative cancel |
| `security` | OAuth 2.1 policy, RFC 8707 audience, issuer, CIMD, DPoP and token-exchange hooks; lockfile pinning and static audits |
| `observability` | SEP-414 W3C Trace Context; OpenTelemetry MCP/GenAI spans/metrics with bounded attributes |
| `ui` | `io.modelcontextprotocol/ui` MCP Apps: HTML resource/CSP separated from a compact model result |
| `client` | Pinned discovery and composable caching, verified skills, lazy resources, streams, MRTR and Tasks helpers |

The SDK owns MCP transport and framing; Blitz supplies application-facing
policies and adapters. For a stateless read service, application code might
need only typed handlers, an immutable catalog and resource templates.
Durable application work adds state explicitly:

```mermaid
flowchart LR
    C["MCP client"]
    H["Stateless HTTP / strict stdio"]
    S["Official SDK + selected Blitz modules"]
    A["Typed application handlers"]
    K["Verified Skills / resource providers"]
    T["Optional overflow / durable task stores"]
    C <-->|discover, call, read, poll| H
    H <--> S
    S <--> A
    S <--> K
    S <--> T
```

See the [architecture guide](docs/guides/architecture.md) for the module
and state boundaries.

### Security is a host responsibility too

Validate the request version/capabilities and HTTP routing mirrors;
authenticate credentials through the host's real verification hook, bind
every access to the complete trusted authorization context, and verify
catalog/skill pins before use. Response cache hints do not grant access.
Signed continuation state is not necessarily encrypted or exactly once.
Persist Tasks before publishing a handle, and do not equate a cancel
acknowledgment with terminal cancellation. Enforce CSP and sandboxing
in the UI host. Keep payloads, credentials and arbitrary text out of
telemetry.

Blitz provides these policy helpers, static schema/annotation/metadata
auditors and synthetic refusal tests. They are not a replacement for the
host's authorization server, actual signature/replay checks, persistence,
job scheduling or consent policy. See
[Chapter 6: Supply-chain security](knowledge/supply-chain-and-auth.md).

## Reference integrations

| Runnable local example | Key features |
| --- | --- |
| [TypeScript edge bulletins](examples/ts-edge-skills-resources/README.md) | Fetch/Worker handler, embedded Skills, URI templates, public cache hints and discovery |
| [Rust operations and reports](examples/rust-ops-mrtr-tasks/README.md) | Tower overflow, Form Mode MRTR, SQLite task records, trace context |
| [Go inventory gateway](examples/go-gateway-registry/README.md) | Embedded Skills, route/admission budgets, correlated subscriptions, card and Registry |
| [Python Apps and A2A handoff](examples/python-apps-a2a/README.md) | Separate HTML/CSP and model summary, distinct peer/MCP task identity, optional synthetic draft files/interceptors |

From the root, build and verify all four with
`nix develop --no-update-lock-file -c bash examples/verify.sh`.
Their Registry documents are publishing templates with reserved HTTPS
example endpoints, not real deployments.

## Optional 2027-03-30 experiments

The next protocol draft is **not** the released default. Use the
`next` channel for draft rollout and explicitly opt into experimental
modules/capabilities. The v2 tree includes local projection schemas and
policy APIs for metadata-first files (`upload_required`), SEP-2624
interceptors, SEP-3415 events, SEP-2053 variants, conditional virtual
filesystem resources, restored embedded metadata and CIMD draft-03.

| Language | Explicit preview entrypoint |
| --- | --- |
| Rust | Cargo feature `experimental-2027-03-30` and experimental client/policy APIs |
| TypeScript | `blitz-mcp/experimental/2027-03-30` |
| Go | `github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330` |
| Python | `blitz_mcp.experimental.v2027_03_30` |

Require explicit application enablement (the `preview` flag where provided)
and peer support. No released entrypoint imports or advertises draft
capabilities by default. Projections over the pinned SDK transport, as
used by the Go/Python preview interop fixtures, do not claim final future
wire compatibility. See [Chapter 8](knowledge/frontier-2027-03-30.md) and
[spec](spec/README.md) for proposal names, limitations and the isolation
contract.

## Knowledge and self-hosted Skills

The [eight-chapter knowledge base](knowledge/INDEX.md) and
[book outline](book/OUTLINE.md) explain the mechanisms, worked examples,
runnable labs, tradeoffs and evidence limits. Each entry records its
confidence tier, sources, workload scope, sample and promotion criteria.

The six [SEP-2640 Agent Skills](docs/skills.md) in `skills/` provide
reusable workflows: `blitz-design`, `blitz-diagnose`, `blitz-eval`,
`blitz-distill`, `blitz-security-audit`, and `blitz-migrate-v2`.
Serve the collection using a directory or embedded Skills provider,
load the relevant entrypoint and verify its attached references before
use. No assumption of native support by every agent client is made.

## Development and verification

The [shared profile schemas](spec/README.md) and
[conformance corpus](conformance/README.md) describe the common supported
subset; native tests exercise each SDK's actual adapters. Run in the
pinned environment:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 -m unittest discover -s conformance -v
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
nix develop --no-update-lock-file -c python3 tools/run_official_conformance.py --dry-run
nix flake check --no-build --no-update-lock-file
```

The [interop runner](tools/README.md) exercises actual pinned SDKs in a
4×4 stable HTTP matrix and supported stdio pairs, with explicit method
coverage limitations. Append `--preview` only for the separate draft
checks. The pinned official conformance referee can be invoked separately
against local servers; its dry run is not official certification. See
the [SDK READMEs](docs/INDEX.md#language-sdks) for strict native
build/typecheck/lint/test gates and [evals](docs/evals.md) for evidence scope.

The [benchmark harness](benchmarks/README.md) compares flat tools,
client tool search, PTC, Skills and an optional declarative CodeAct arm
with authored synthetic inputs. It reports exact modeled bytes and an
explicitly hypothetical token conversion, **zero actual model tokens**.
No paid inference, generated code execution or real transcripts are
part of the suite. Use the [field-observation guide](docs/field-observation.md)
for local, minimized diagnostics.

## License

[Apache License 2.0](LICENSE).
