# Packaging & Release Guide

Blitz MCP publishes coordinated releases across **four package ecosystems** plus **Nix / GitHub Releases** for the sandbox runtime binaries.

## Package Matrix

| Ecosystem | Registry | Package Name(s) | Source Directory | Versioning |
|---|---|---|---|---|
| **Rust** | [crates.io](https://crates.io) | `blitz-core`, `blitz-manifest`, `blitz-sandbox`, `blitz-server`, `blitz-mcp` | `crates/*` | `vX.Y.Z` (workspace lockstep) |
| **TypeScript** | [npmjs.com](https://www.npmjs.com) | `blitz-mcp` | `packages/ts` | `vX.Y.Z` |
| **Python** | [pypi.org](https://pypi.org) | `blitz-mcp` (import `blitz_mcp`) | `packages/python` | `vX.Y.Z` |
| **Go** | [pkg.go.dev](https://pkg.go.dev) | `github.com/dravengarden/blitz-mcp/sdk/go` | `sdk/go` | `sdk/go/vX.Y.Z` |
| **Runtime Binaries** | Nix Flake + GitHub Releases | `blitz-runtime`, `blitz-supervisor-static`, `blitz-gen` | `flake.nix` | `vX.Y.Z` |

## Cross-Language Parity Guarantee

All four ecosystems run the exact same machine-readable test vectors from [`spec/vectors/`](../../spec/vectors/) in CI:
- `spec/vectors/encoding/v1.json` — raw JSON ingress rejection codes, RFC 8785 canonicalization, and `sha256:` digests
- `spec/vectors/frames/v1.json` — HMAC-SHA256 frame authentication, direction secrets, contiguous chunk assembly, and single-terminal transitions

## Pre-Release Checklist

Run every ecosystem's test suite and package dry-run locally before tagging:

```bash
# 1. Spec & cross-language vectors
python3 tools/check_spec.py
python3 -m unittest discover -s eval/p0

# 2. Rust crates (check, clippy, tests, packaging list)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
for crate in blitz-core blitz-manifest blitz-sandbox blitz-server blitz-mcp; do
  cargo package -p "$crate" --no-verify --list >/dev/null
done

# 3. TypeScript (npm)
node --test packages/ts/test/*.test.mjs
(cd packages/ts && npm pack --dry-run)

# 4. Python (PyPI)
PYTHONPATH=packages/python/src python3 -m unittest discover -s packages/python/tests

# 5. Go module
(cd sdk/go && go test -race ./...)
```

## Publishing Order & Commands

### 1. Rust (`crates.io`)
Publish in strict topological dependency order (waiting ~15s between dependent crates for index propagation):

```bash
cargo publish -p blitz-core --locked
cargo publish -p blitz-manifest --locked
cargo publish -p blitz-sandbox --locked
cargo publish -p blitz-server --locked
cargo publish -p blitz-mcp --locked
```

### 2. TypeScript (`npmjs`)
```bash
cd packages/ts
npm publish --access public --provenance
```

### 3. Python (`PyPI`)
```bash
cd packages/python
python3 -m build
twine upload dist/*
```
*(In GitHub Actions, `.github/workflows/release.yml` uses PyPI OIDC Trusted Publishing so no long-lived API token is stored.)*

### 4. Go (`pkg.go.dev`)
Go modules are published via Git tag. Because the Go module lives in the `sdk/go` subdirectory, push **both** the root release tag and the Go submodule tag:

```bash
git tag -a v0.1.0 -m "Release v0.1.0"
git tag -a sdk/go/v0.1.0 -m "Go SDK v0.1.0"
git push origin v0.1.0 sdk/go/v0.1.0
```

Then warm the Go module proxy:
```bash
GOPROXY=https://proxy.golang.org go list -m github.com/dravengarden/blitz-mcp/sdk/go@v0.1.0
```

### 5. Automated CI Release (`.github/workflows/release.yml`)
Pushing a `vX.Y.Z` tag runs `.github/workflows/release.yml`, which:
1. Verifies all 4 language test suites and `check_spec.py`.
2. Publishes Rust crates (when `CARGO_REGISTRY_TOKEN` is configured), npm (`NPM_TOKEN` or OIDC provenance), and PyPI (OIDC Trusted Publisher).
3. Builds and attaches static Linux `blitz-supervisor` and `blitz-gen` binaries to the GitHub Release.
