# Packaging and releases

## Packages

| Ecosystem | Source | Version | Available from |
| --- | --- | --- | --- |
| npm | [packages/ts](../../packages/ts/README.md) | 2.0.1 | Tarball on the GitHub Release |
| Rust | [crates](../../crates/blitz-mcp/README.md), eleven crates in lockstep | 2.0.1 | Git tag `v2.0.1` |
| Python | [packages/python](../../packages/python/README.md) | 2.0.1 | Wheel on the GitHub Release |
| Go | [sdk/go](../../sdk/go/README.md) | 0.2.0 | Go module proxy, tag `sdk/go/v0.2.0` |

The [README](../../README.md#install) has the commands. No package is on npm,
crates.io or PyPI yet.

The Go module stays on major version 0. Version 2 would need a `/v2` module path,
and the Go SDK does not promise that stability yet.

Dependencies on the official MCP SDKs are exact. Releases target MCP 2026-07-28;
draft 2027-03-30 code ships only behind its opt-in entrypoints.

## Release

1. Set the same version in `packages/ts/package.json`, `Cargo.toml` and
   `packages/python/pyproject.toml`, and refresh their lockfiles.
2. Update the versions in the README, the website and the table above.
3. Merge with CI green. Tag `vX.Y.Z`, and `sdk/go/v0.Y.Z` for Go. Push the tags.

The [release workflow](../../.github/workflows/release.yml) repeats CI on the tag,
compares versions, and creates a GitHub Release with the npm tarball, the Python
distributions and `SHA256SUMS`. Never move or reuse a tag.

## Publish to a registry

This cannot be undone, so it is a manual run of the same workflow on the tag:

```sh
gh workflow run release.yml --ref v2.0.1 -f registry=npm
```

| Registry | Needs |
| --- | --- |
| `npm` | Secret `NPM_TOKEN` in the `npm` environment |
| `crates.io` | Secret `CARGO_REGISTRY_TOKEN` in the `crates-io` environment |
| `pypi` | A trusted publisher for this repository, `release.yml` and the `pypi` environment |

The run fails without them. Give each environment a required reviewer. After the first
publication, change the install commands and remove the warning in the README.
