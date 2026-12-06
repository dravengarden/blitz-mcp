# Self-hosting the Blitz Agent Skills

The repository contains six authored Agent Skills, packaged as
`SKILL.md` entrypoints with small lazy reference files. They provide
engineering workflows, not new executable tools. Serve them through
Blitz's providers using the SEP-2640 extension
(`io.modelcontextprotocol/skills`), or install the reviewed directories
locally on a host that supports Agent Skills.

The SEP is Final; the extension spec targeted by this profile is Beta.
That stage, the released MCP version and the actual client capability are
different facts. Do not claim that an agent harness supports remote
loading until its version and behavior have been tested.

## Collection

| Skill | Use when | Optional reference in its bundle |
| --- | --- | --- |
| [blitz-design](../skills/blitz-design/SKILL.md) | Choosing modules for a workload and reviewing presentation costs | [Decision matrix](../skills/blitz-design/references/decision-matrix.md) |
| [blitz-diagnose](../skills/blitz-diagnose/SKILL.md) | Isolating a contract, state, scope or context regression | [Failure map](../skills/blitz-diagnose/references/failure-map.md) |
| [blitz-eval](../skills/blitz-eval/SKILL.md) | Running local deterministic verification and comparing presentations | [Evidence record](../skills/blitz-eval/references/evidence-record.md) |
| [blitz-distill](../skills/blitz-distill/SKILL.md) | Turning reviewed evidence into a scoped knowledge update | [Frontmatter template](../skills/blitz-distill/references/frontmatter-template.md) |
| [blitz-security-audit](../skills/blitz-security-audit/SKILL.md) | Reviewing pinned catalogs, auth hooks and other defensive boundaries | [Audit sheet](../skills/blitz-security-audit/references/audit-sheet.md) |
| [blitz-migrate-v2](../skills/blitz-migrate-v2/SKILL.md) | Moving from archived v0.1 or a legacy MCP service | [Migration map](../skills/blitz-migrate-v2/references/migration-map.md) |

An entrypoint contains the objective, required inputs, procedure, scope
and output expectations. Read the specific attached reference when
needed, not all six bundles into every context. Repository-root paths
mentioned in the procedures are local checkout references; they are
**not** additional files automatically available via the remote skill.
The procedures include a fallback for hosts without that checkout or
a command runner: report what has not been verified.

## Validate the collection

From the root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
```

The directory checker validates JSON-compatible YAML frontmatter,
name/directory agreement, real files, limits (512 files, 16 MiB per
skill), and builds the complete SEP-2640 manifest of decoded byte
sizes and `sha256:` digests. It checks any optional detached manifest
against the generated entry. No checked-in detached manifest is needed
for this collection; providers derive manifests from actual files.
Keep the skill release directory immutable while it is being served
and replace it atomically when updating. Do not mount the entire
repository or a mutable untrusted directory as the skill root.

## Host the public collection in any SDK

The fragments below show the **Skills registration** pieces for an
existing stable server. They assume the application's working directory
is the repository root or a reviewed copy of `skills/` at the same
path. Use the normal transport and authorization setup from the
[language guides](INDEX.md#language-sdks). These examples serve the
authored public content; for a restricted collection supply per-request
trusted authorization policies from your host. Do not expose an
unauthenticated synthetic service on an untrusted network.

### TypeScript

```ts
import { createServer, createHttpHandler } from "blitz-mcp";
import { attachSkills, loadDirectorySkills } from "blitz-mcp/skills";

const provider = await loadDirectorySkills("./skills");
const handler = createHttpHandler(() => {
  const server = createServer({ name: "example.test/blitz-skills", version: "2.0.0" });
  attachSkills(server, {
    providers: [provider],
    directoryRead: true,
    cacheHint: { ttlMs: 60000, cacheScope: "public" },
  });
  return server;
});

// Mount handler.fetch on the regular stable HTTP host.
```

The directory provider snapshots bytes; on an edge host use the
embedded/memory provider instead, as in
[the edge example](../examples/ts-edge-skills-resources/README.md).
Supply a trusted `filter` to `attachSkills` for a personalized
catalog; it forces private hints. Clients declare `SKILLS_EXTENSION`
when constructing the SDK client and use `VerifiedSkills`.
See [TypeScript Skills](../packages/ts/README.md#skills).

### Rust

In a setup function returning the Blitz result type:

```rust
use blitz_mcp::skills::{Access, Catalog, DirectoryProvider};
use std::path::Path;

let mut catalog = Catalog::new(60_000, false, true);
for provider in DirectoryProvider::collection(Path::new("skills"), 128)? {
    catalog.add(provider, Access::Public)?;
}
```

This bounds the collection traversal and snapshots all entrypoints.
Build/reload outside latency-sensitive async handlers. Advertise the
Skills extension and `directoryRead` capability in discovery, and
delegate SDK Skills list/get, resource read and directory read methods
to the catalog with the authorized principal. Use `Access::Principals`
and a private filtered view for restricted skills. The
[Rust operations example](../examples/rust-ops-mrtr-tasks/README.md)
shows the delegated rmcp handlers with an embedded provider; the
[Rust facade guide](../crates/blitz-mcp/README.md) describes the
verified client path.

### Go

Inside the normal server setup, import `os`,
`github.com/modelcontextprotocol/go-sdk/mcp` and the Blitz
`sdk/go/protocol` and `sdk/go/skills` packages:

```go
caps := &mcp.ServerCapabilities{}
caps.AddExtension(skills.Extension, map[string]any{"directoryRead": true})
s := protocol.NewServer("example.test/blitz-skills", "2.0.0", caps)
catalog := skills.Catalog{{
    Provider: skills.FSProvider{FS: os.DirFS("skills"), Base: "skill://blitz"},
}}
if err := skills.RegisterWithTTL(s, catalog, 60000); err != nil {
    return err
}
if err := skills.RegisterDirectory(s, catalog, 60000); err != nil {
    return err
}
```

The example assumes an error-returning setup function. For embedded
hosting supply `fs.Sub`/an `embed.FS` rooted at the collection instead.
Use `Catalog` sources with caller-dependent `Allow` callbacks for
restricted views. `client.ReadVerified` and the approval helpers
verify bytes and manifest binding. The
[Go gateway](../examples/go-gateway-registry/README.md) demonstrates
capability setup, embedded Skills and the actual SDK transport.

### Python

```python
from pathlib import Path

from blitz_mcp import Server
from blitz_mcp.skills import DirectorySkillProvider, SkillCatalog

server = Server(
    "blitz-skills",
    skills=SkillCatalog(
        [DirectorySkillProvider(Path("skills"))],
        ttl_ms=60000,
        directory_read=True,
    ),
)
```

The directory provider snapshots off the event loop; point it at an
immutable trusted release directory. `Server` registers the Skills
handlers; mount `server.http_app()` or use the regular stdio entry.
Use `filter_skill` / provider permissions and a trusted principal
resolver for restricted content. `Client(..., skills=True)` exposes
`client.skills` and `read_verified` with approval invalidation.
The [Python SDK guide](../packages/python/README.md#skills-and-resources)
describes the full loading path; the
[Python Apps example](../examples/python-apps-a2a/README.md) uses an
embedded bundle.

## Client loading and trust

1. Connect to a configured trusted origin and negotiate the released
   version and Skills extension with `server/discover`. Directory
   reads also require `directoryRead`.
2. Use `skills/list`. Choose a relevant description and hold the
   exact full `skill://.../SKILL.md` URI and manifest, refreshing with
   `skills/get` if needed. Providers may namespace URIs, so use the
   actual advertised URI rather than guess it from the directory name.
3. Check origin/scope and reviewed manifest pins/approval. Refuse
   missing or changed pins, unlisted files and dynamic entries on the
   content-bound path.
4. Fetch the entrypoint and its selected reference by ordinary
   `resources/read`; verify decoded byte length and SHA-256 against
   the held manifest and check entrypoint frontmatter. Use a verified
   SDK loader rather than injecting raw network text into a prompt.
5. If the manifest or origin changes, invalidate approval and refresh
   only through an explicit review. Filter every list/get/read and
   directory access with the current authorization context; personalized
   results must be private. A skill never grants access or executes itself.

See [Chapter 2](../knowledge/skills-over-mcp.md) for a worked manifest
and [Chapter 6](../knowledge/supply-chain-and-auth.md) for the trust anchor.
The local [interop suite](../tools/README.md) tests a synthetic demo
manifest between actual SDKs, with the documented named-method limits;
it is not universal agent-harness support. The
[illustrative client matrix](../benchmarks/datasets/client-matrix.json)
records unknown product support rather than guessed capability.

For older local CodeAct integration instructions see the
[release/v0.1 archive](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1/skills)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
