# AGENTS.md

Guidance for coding agents working on Blitz MCP v2.

- Build composable server and client libraries on the official MCP SDKs in
  TypeScript (`packages/ts`), Rust (`crates/`), Go (`sdk/go`), and Python
  (`packages/python`). Do not fork an SDK or impose a proprietary tool surface.
- Default to stateless MCP `2026-07-28` and its official extensions. Do not
  implement a compatibility handshake or session-based fallback. The historical
  v0.1 implementation is preserved on `release/v0.1`.
- Keep modules independent: skills, resources, discovery, MRTR, tasks,
  security, observability, UI, and client composition. Negotiate optional
  extensions per the protocol; do not silently enable them.
- Isolate draft `2027-03-30` features behind explicit experimental opt-in:
  - Rust feature `experimental-2027-03-30`
  - TypeScript subpath `blitz-mcp/experimental/2027-03-30`
  - Go package `experimental/v20270330`
  - Python module `blitz_mcp.experimental.v2027_03_30`
  Never import or advertise experimental capabilities from default entrypoints.
- Use the pinned Nix development shell and exact dependency versions with
  committed lockfiles. Do not rely on toolchain downloads or floating SDKs.
- Quality gates: TypeScript strict settings and no public `any`; Rust 2024,
  no unsafe code, documented APIs and pedantic Clippy; Go context propagation,
  vet, race tests and strict linting; Python 3.12+, async-first, typed public
  APIs and strict basedpyright.
- Treat `spec/` and `conformance/` as the common cross-language contracts for
  the supported subset of MCP. Keep positive and negative vectors in sync with
  every language. Validate them with
  `nix develop -c python3 tools/check_conformance.py` and
  `nix flake check --no-build`; see `conformance/README.md` for the fixture format.
- Fail closed on access, integrity, and version checks. Never log credentials,
  tool arguments, resource contents, or unrestricted telemetry dimensions.
- Use deterministic, synthetic fixtures and reserved example domains only.
  Never commit private infrastructure details, accounts, credentials, real
  transcripts, or non-synthetic datasets. Do not run paid live-model benchmarks
  as part of conformance.
- Code, comments, docs, and commit messages are in English.
