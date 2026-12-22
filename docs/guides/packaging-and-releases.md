# Packaging and releases

## Packages

| Ecosystem | Source | Version | Available from |
| --- | --- | --- | --- |
| npm | [packages/ts](../../packages/ts/README.md) | 2.1.0 | [npm](https://www.npmjs.com/package/blitz-mcp) |
| Rust | [crates](../../crates/blitz-mcp/README.md), eleven crates in lockstep | 2.1.0 | [crates.io](https://crates.io/crates/blitz-mcp) |
| Python | [packages/python](../../packages/python/README.md) | 2.1.0 | Wheel on the GitHub Release |
| Go | [sdk/go](../../sdk/go/README.md) | 0.2.0 | Go module proxy, tag `sdk/go/v0.2.0` |

The [README](../../README.md#install) has the commands. The Python package
is not on PyPI yet.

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
gh workflow run release.yml --ref vX.Y.Z -f registry=npm
```

The workflow stores no registry token. Each registry must list this repository,
`release.yml` and the environment as a trusted publisher:

| Registry | Environment | Set up |
| --- | --- | --- |
| `npm` | `npm` | `npm trust github blitz-mcp --file release.yml --repo dravengarden/blitz-mcp --env npm --allow-publish` |
| `crates.io` | `crates-io` | In the settings of each of the eleven crates |
| `pypi` | `pypi` | As a pending publisher, before the first publication |

npm drops a new configuration that has no successful publication within two days,
so add it just before the next release. A new crate needs its first version published with a
token before it can have a trusted publisher. After the first PyPI publication,
change the install command and remove the warning in the README.
