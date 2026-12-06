# Packaging and releases

Blitz MCP v2 is developed from one source tree with exact SDK/dependency
pins and shared protocol/behavior contracts. The package coordinates
below describe the source; registry publication is a separate release
decision. Do not assume v2 has already been uploaded or use an unpinned
registry install as a substitute for the v2 source.

## Source packages and pins

| Ecosystem | Package source | Supported toolchain / SDK |
| --- | --- | --- |
| Rust / crates.io | [crates/blitz-mcp](../../crates/blitz-mcp/README.md) facade, eleven workspace crates in lockstep at 2.0.0 | Rust 1.99.1 / edition 2024, rmcp 3.12.1; `Cargo.lock` |
| npm | [packages/ts](../../packages/ts/README.md), `blitz-mcp` 2.0.0, ESM subpaths | Node 24+, official server/client 2.4.0, Zod 4.6.7; `package-lock.json` |
| PyPI | [packages/python](../../packages/python/README.md), `blitz-mcp` 2.0.0 (`blitz_mcp`) | Python 3.12+, mcp 2.3.0, typed async modules; `uv.lock` |
| Go modules | [sdk/go](../../sdk/go/README.md), `github.com/dravengarden/blitz-mcp/sdk/go` | Go 1.25+, go-sdk v1.9.0; `go.mod`, `go.sum` |
| Nix | Repository development shell | Pinned `flake.lock`; no historical sandbox binary bundle |

Use local source dependencies for development as the four
[example projects](../../examples/README.md) do: npm file, Cargo
path, Go module replacement and uv path source. When publishing,
preserve appropriate exact package/SDK versions and update locks in a
reviewed change. Rust independent crates can be consumed without
all facade features. TypeScript subpaths and Python/Go domain packages
allow selective composition, not a mandatory runtime.

The Go module currently declares a path without a `/v2` suffix.
Before a stable major-version registry release, explicitly resolve
Go's semantic import versioning/module-path and submodule tag scheme
and test downstream resolution. Do not prescribe an untested
`@v2.0.0` fetch for that path.

## Release and preview policy

Released builds target MCP 2026-07-28 only. The `v2` branch is the
integration branch in the approved [plan](../plan-v2-modern-mcp.md);
the intended default release follows final integrated verification.
The draft rollout channel is `next` with explicit preview opt-in.
The local v2 source includes gated experimental projections, but
no default entrypoint depends on or advertises them. The SDK
entrypoints and flags are listed in
[Chapter 8](../../knowledge/frontier-2027-03-30.md).
A release of projection code does not declare the proposal finalized.

The immutable [v0.1.1 tag](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)
and [release/v0.1 branch](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
preserve existing consumers and their docs. Do not update or reuse
historical tags for this incompatible architecture.

## Local pre-release checks

From the repository root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 -m unittest discover -s conformance -v
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c python3 -m unittest discover -s tools -p 'test_*.py' -v
nix develop --no-update-lock-file -c python3 -m unittest discover -s eval -v
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py --preview
nix develop --no-update-lock-file -c bash examples/verify.sh
nix flake check --no-build --no-update-lock-file
```

Follow the native SDK README gates as well:

- [Rust](../../crates/blitz-mcp/README.md): format, pedantic Clippy,
  workspace all-feature tests and the facade without default features.
- [TypeScript](../../packages/ts/README.md): npm ci, build, tsgo
  strict typecheck, Oxlint/Oxfmt, unit/live tests and npm pack dry run.
- [Go](../../sdk/go/README.md): formatting, module verification,
  vet, race tests, lint.
- [Python](../../packages/python/README.md): uv sync locked,
  Ruff checks/format, strict basedpyright and pytest.

Check package contents: public API declarations/types, readmes/license,
intended schemas/assets and no private data, credentials, local logs
or unintended build artifacts. Resolve and test the intended published
artifact with the target consumer and a matching pinned SDK. Distinguish
the reference checker, actual language behavior and live interop.
Use the [official referee wrapper](../../tools/README.md#official-conformance-referee)
for selected upstream scenarios; a dry run or a green local subset
alone is not official certification.

## Publication readiness

The current development CI is [.github/workflows/ci.yml](../../.github/workflows/ci.yml).
The historical tag-triggered
[release workflow](../../.github/workflows/release.yml) still references
v0.1 tools/crates and legacy toolchain assumptions in the v2 integration
source. It is **not** a verified v2 publication pipeline. Update and
test that automation separately before issuing v2 tags; do not run a
legacy publisher against this tree.

A coordinated release requires, in addition to the above checks:

1. Confirm the final pinned protocol, SDKs, version metadata, native
   package contents and preview isolation. Record exact verification
   results and supported/unsupported coverage.
2. Validate Rust publication in dependency order (protocol, independent
   domains, client, facade), npm ESM declarations/subpath packaging,
   Python wheel/sdist with `py.typed`, and the resolved Go major
   version/path/tags. Check lockfiles and registry package names.
3. Align release automation with the v2 toolchain and package topology.
   Review reproducibility, provenance and registry authorization
   configuration. Do not publish example deployment placeholders or
   historical static sandbox binaries.
4. Obtain the release maintainer's explicit merge/push/publish decision
   after the integrated gate. Publication credentials and registry
   settings belong outside public docs/source; no login or publishing
   is needed for local verification.

No paid live-model comparison is a v2 release gate. Any future empirical
performance claim must satisfy the separate evidence policy in
[knowledge](../../knowledge/INDEX.md).
