# Blitz MCP

**Status: pre-alpha, phase P0. Specification drafts, a manifest generator, a
zero-token evaluation harness, a development-mode program sandbox and a
read-only MCP server with a runnable demo exist. Not production-ready. Nothing here is
stable.**

Blitz MCP is an aggressive, bleeding-edge toolkit for building extremely
token-efficient [Model Context Protocol](https://modelcontextprotocol.io)
servers in CodeAct style: an agent sends one small program that composes many
server operations inside a sandbox and gets back only the JSON it selected,
instead of calling dozens of individually described tools.

It is **not** another MCP SDK. It layers on the official SDKs and adds:

- a normative **lean CodeAct read profile** (`status`, `read`, optional
  `execute`) with on-demand, revisioned help;
- a trusted Rust core (broker, authorization decisions, budgets, sandbox
  supervision) with thin hosts for **Rust, Go, TypeScript and Python**;
- composable interfaces with reference adapters and guides, so integrators
  assemble only what they need;
- an **evals toolbox** that measures token efficiency and call correctness
  scientifically across real agent clients, models and versions;
- **field observation**: server telemetry and client transcript auditing that
  use the same metric schema as the evals;
- Agent Skills that analyze a repository and propose an integration plan;
- **Blitz Memory**, a clean-room reference server.

Blitz tracks the newest MCP revision, draft features, official extensions and
SDK prereleases on an explicit `next` channel, behind exact pins and automated
gates. The default branch and install path follow released versions.

## Scope of v1

v1 is a **read-path** toolkit. The optional `execute` tool passes a single
integrator-implemented action through authorization and telemetry and makes
**no idempotency or exactly-once claim**. Crash-safe writes are a separate,
specification-first track ([Blitz Writes](docs/writes/README.md)).

All differentiation claims are hypotheses until the
[P0 go/no-go spike](docs/spike/p0-preregistration.md) measures them against
flat tools and existing code-mode implementations.

## Repository map

| Path | Contents |
|---|---|
| [`docs/INDEX.md`](docs/INDEX.md) | Documentation index and reading order |
| [`docs/profile/v1.md`](docs/profile/v1.md) | Lean CodeAct read profile v1 (draft, normative once accepted) |
| [`docs/adr/`](docs/adr/) | Architecture decision records |
| [`docs/spike/`](docs/spike/) | P0 spike preregistration |
| [`docs/writes/`](docs/writes/) | Blitz Writes track (future) |
| [`docs/roadmap.md`](docs/roadmap.md) | Version policy and phases |
| [`docs/evals.md`](docs/evals.md), [`docs/field-observation.md`](docs/field-observation.md) | Evals toolbox and field observation |
| [`docs/skills.md`](docs/skills.md), [`docs/blitz-memory.md`](docs/blitz-memory.md) | Skills and the reference server |
| [`docs/frontier-2026-11.md`](docs/frontier-2026-11.md) | Landscape snapshot behind the design |
| [`spec/`](spec/) | Machine-readable schemas and test vectors; check with `python3 tools/check_spec.py` |
| [`eval/p0/`](eval/p0/) | Zero-token P0 harness: fixture, tasks, graders, statistics, power simulation |
| [`crates/blitz-core/`](crates/blitz-core/) | Trusted core building blocks (P1, in progress): strict raw ingress and digests, authenticated frame protocol, run budgets |
| [`crates/blitz-sandbox/`](crates/blitz-sandbox/) | Supervisor, workerd runtime in bubblewrap, JS shim and broker (P1, in progress; production mode with seccomp denylist, pending consolidated review) |
| [`crates/blitz-server/`](crates/blitz-server/) | MCP server (rmcp 3.12): `status` and `read`, both protocol eras |
| [`crates/blitz-commerce-demo/`](crates/blitz-commerce-demo/) | Runnable demo server over the synthetic commerce fixture |
| [`crates/blitz-manifest/`](crates/blitz-manifest/) | Manifest validation and the reference generator (`blitz-gen`) for program-facing TS declarations and help |
| [`examples/commerce/`](examples/commerce/) | Example manifest with generated `api.d.ts` and `help.json` |
| [`tools/`](tools/) | Reference digest validator, P0 decision rule, spec checker |

## Name

Unrelated projects also use "blitz" with MCP, for example the `blitz-mcp`
executable shipped in `@codewithkenzo/blitz` and the `blitz-macos` app. This
project publishes under `blitz-mcp` on GitHub, npm, crates.io and PyPI.

## License

[Apache License 2.0](LICENSE).
