---
id: skills-over-mcp
title: "Chapter 2 — Skills over MCP (SEP-2640): Progressive Workflows & Integrity"
direction: pattern
confidence: provisional
sources:
  - spec/2026-07-28/skills.schema.json
  - spec/README.md
  - conformance/skills/vectors.json
  - conformance/README.md
  - examples/ts-edge-skills-resources/README.md
  - examples/go-gateway-registry/README.md
  - benchmarks/README.md
  - docs/skills.md
model_and_client: "No live model; statically checked SEP-2640 skills, pinned SDK adapters and one synthetic presentation model"
workload_scope: "Static and dynamic instruction catalogs with lazy entrypoint and reference loading under public or tenant-filtered policy"
sample_size: "35 Skills vectors, one authored report comparison and six repository skills; zero model trials"
order_and_cache_control: "Fixed manifest bytes and ordering; deterministic presentation inputs; no provider cache observations"
promotion_criteria: "Verify full manifests and authorization on every supported language/client; measure real loading and success with randomized cache-controlled powered A/B and decision_rule_ab_v1 go before claiming token or outcome gains"
---

# 2. Skills over MCP: progressive workflows and integrity

A typed tool describes an operation. A skill describes *when* to use several
operations, what evidence is needed, and what to do when assumptions fail.
Exposing a thousand-line workflow in every tool description makes it
expensive to select an operation and difficult to change the workflow
without changing the catalog.

SEP-2640 provides a way to describe skills over MCP. Its SEP is Final; the
extension specification used by the pinned Blitz profile is Beta. Treat
that distinction separately from the released core revision and from
whether a particular host implements the extension. The namespace is
`io.modelcontextprotocol/skills`. The public v2
[Skills collection](../docs/skills.md) is an example of the format and can
be hosted using the same provider APIs as other instruction bundles.

## 2.1 Author for progressive disclosure

Design three layers of information:

1. **Selection metadata**: a specific name and description make it possible
   to select a workflow without loading its contents. List only what the
   caller can use.
2. **Entrypoint**: `SKILL.md` explains the goal, required inputs,
   procedure, completion criteria and stopping conditions. It must be
   useful without loading every reference.
3. **Supporting files**: examples, decision tables, schemas or reference
   instructions loaded only when needed. They belong to the same integrity
   and access boundary as the entrypoint.

For the book's regional bulletin example, the workflow might be:

```text
region-status/
  SKILL.md
  references/
    units.md
```

The frontmatter in `SKILL.md` is ordinary YAML, for example:

```yaml
---
name: region-status
description: Summarize a regional service bulletin; load units guidance when comparing regions.
license: Apache-2.0
---
```

The directory name and `name` agree; the profile permits lowercase
alphanumeric groups separated by hyphens, up to 64 characters, and a
nonempty description up to 1024 characters. Use explicit strings for
ambiguous YAML scalars. Duplicate mapping keys, missing descriptions and
non-JSON metadata types are refused. The body says to call the typed
regional status tool, read a bulletin only if the summary does not suffice,
and consult the units reference when comparing durations.

A skill is data and instructions, not a credential or executable plugin.
A file may provide an example for an authorized tool, but cannot grant a
permission or waive a host confirmation. Do not hide executions or
external fetches behind skill loading. When the host lacks native Skills
support, a human may explicitly install the audited directory locally;
ordinary MCP tools remain independent of the extension.

## 2.2 Follow the actual protocol

After the client learns the server supports Skills, its per-request
capabilities include (inside the standard `params._meta`):

```json
{
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientCapabilities": {
    "extensions": {"io.modelcontextprotocol/skills": {}}
  }
}
```

The RPC sequence is deliberately simple:

| Method | Data obtained | When to use |
| --- | --- | --- |
| `skills/list` | A page of entries with URI, frontmatter, resources manifest and cache hints on the result | Find relevant workflows; respect any cursor |
| `skills/get` | One selected entry by its full `skill://…/SKILL.md` URI | Refresh or retrieve the selected manifest |
| `resources/read` | Ordinary text or blob resource bytes | Load the entrypoint or a listed supporting file |
| `resources/directory/read` | Direct children of a directory, not file bodies | Optional browsing, only with negotiated `directoryRead` |

A list or get response is not the contents of the skill. A client can hold
the manifest returned by listing and obtain bytes on demand; a fresh get
can be useful when there is uncertainty about the version. Directory
browsing is not a way to bypass the manifest requirement.

Here is the *Skill object* from one synthetic shared test, not a live listing:

```json
{
  "uri": "skill://samples/sample-notes/SKILL.md",
  "frontmatter": {
    "name": "sample-notes",
    "description": "Summarize sample notes.",
    "license": "Apache-2.0",
    "metadata": {"edition": "1"}
  },
  "resources": [
    {
      "uri": "skill://samples/sample-notes/SKILL.md",
      "size": 157,
      "digest": "sha256:dc393f4d09fb5034e6e6d64f8e65eee6e1f7052b180bc8743d0d9d629076bb1b"
    },
    {
      "uri": "skill://samples/sample-notes/assets/sample.bin",
      "size": 4,
      "digest": "sha256:3d1f57c984978ef98a18378c8166c1cb8ede02c03eeb6aee7e2f121dfeee3e56"
    },
    {
      "uri": "skill://samples/sample-notes/references/guide.md",
      "size": 43,
      "digest": "sha256:c972ca5fc8a6099dc385bdd13968120f7f6c2588fb6a7712ac6e8f751f6c4feb"
    }
  ]
}
```

See the `manifest-bytes` and `verify-entrypoint` cases in
[the Skills suite](../conformance/skills/vectors.json). The static manifest
contains *every* file under the skill root including the entrypoint and
nested files; Blitz sorts by URI, caps at 512 files and 16 MiB total, and
rejects duplicate/ambiguous paths and links in directory providers. Hashes
are of raw UTF-8 or binary bytes, not normalized Markdown, base64 spelling
or a reconstructed YAML object.

## 2.3 Integrity before interpretation

The important time to verify a file is *before* it can influence a model
or cause an action. A verified loader needs a trusted origin, a manifest
accepted under a deliberate approval policy and a file identity. Resolve
references inside the held manifest, not against arbitrary paths supplied
by the body. Verify URI membership, decoded byte size, SHA-256 equality,
and for the entrypoint, agreement of parsed frontmatter with the catalog.

A sensible approval record binds all of these properties:

- server origin and the complete authorization context;
- the skill URI, frontmatter and the entire static manifest;
- reviewed tool/policy scope at which loading the skill is allowed.

If a reference's digest changes, the skill's approval is stale even when
its entrypoint did not change. Missing files, wrong origin, duplicate
entries and unexpected hashes fail closed. Fetch the new manifest as data
and obtain a new review; do not silently refresh pins based on the same
untrusted response. Reordering otherwise identical resource entries is not
a change to the file bundle. Do not confuse a hash match with trust in an
unknown author. Chapter 6 discusses the trusted anchor for a pin.

```mermaid
flowchart TD
    L["List/get authorized manifest"]
    A["Check origin, scope, approval"]
    R["Read listed file"]
    V{"Expected bytes and metadata?"}
    U["Expose verified file for interpretation"]
    X["Refuse; invalidate approval and review"]
    L --> A --> R --> V
    V -- yes --> U
    V -- no --> X
```

Dynamic generation is a valid use case. A dynamically generated entry
declares `"resources": "dynamic"` instead of presenting a static manifest
that cannot be kept true. This does *not* establish content-bound approval.
The verified-file path refuses dynamic content; an application that chooses
to display it uses its own explicit policy and treats it as untrusted
generated data. Keep a reviewed static workflow separate from a dynamic
report that the workflow consumes.

## 2.4 Providers and tenant views

The SDK layers support trusted directory snapshots, embedded/in-memory file
collections, and dynamic/custom providers. Use a directory on a developer
machine, a built-in byte snapshot for an edge worker, and a dynamic provider
only where the content really cannot be immutable. Reload directory
snapshots as complete units; do not serve a half-updated manifest while
reading files from a mutable untrusted mount.

The same trusted request policy applies to list, get, file read and
directory read. A personalized view is always `cacheScope: "private"`,
including an empty result. If hiding a nested skill would leave its files
in an enclosing manifest, that enclosing entry must also be treated
conservatively; otherwise even an entry that cannot be fetched could leak
names or digests. Never make cache visibility the only access control.

The language adapters have the same goal without an SDK fork:

| Language | Serve a collection | Verify on the client |
| --- | --- | --- |
| TypeScript | `loadDirectorySkills` / `MemorySkillProvider`, `attachSkills` | `VerifiedSkills` |
| Rust | `DirectoryProvider::collection` / `EmbeddedProvider`, `Catalog`, delegated SDK handlers | `client::Client` verified skill reads |
| Go | `skills.FSProvider` with `fs.FS` / `embed.FS`, `skills.RegisterWithTTL` | `client.ReadVerified`, approval binding |
| Python | `DirectorySkillProvider` / `MemorySkillProvider`, `SkillCatalog` | `SkillClient.read_verified`, `ApprovalStore` |

See [hosting the six Blitz skills](../docs/skills.md) for concrete setup,
and each [SDK README](../docs/INDEX.md#language-sdks) for signature-level
guidance. Real client-level evidence is more specific than the extension
label: a client may support list/get but not a directory call or not choose
to load the skill during model inference. Record what was actually tested.

## 2.5 Lab and evidence limits

Validate the self-hostable collection and the raw-byte policy cases:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c examples/ts-edge-skills-resources/smoke.sh
```

In the edge sample, choose the workflow by name, inspect its manifest and
load just the units reference when needed. As a paper exercise, consider
a one-character change to that reference with the same byte count. The
`verify-digest-mismatch` vector demonstrates why a size check alone is
insufficient; `approval-invalidated` checks the entire manifest, and
`list-empty-private` checks that an empty personalized view stays private.

In the [synthetic cost comparison](../benchmarks/README.md), the Skills arm
uses 2,867 bytes of abstract model-visible context versus 8,885 for flat
tools for one report task. That comparison includes a skill index/manifest,
a lazy entrypoint and selected tool descriptors. It assumes the host really
uses that loading policy. There are zero model calls; the result is not
proof that an agent will choose the relevant skill, perform the workflow
successfully, or save those tokens. A long catalog of full manifests or
multiple redundant loads could erode the benefit. Measure descriptor
selection, loads, additional turns, verified success and all-trial spend
under a preregistered design.

Progressive disclosure extends naturally to large *data* payloads. We
turn next to ordinary resources and the distinction between a reference
to a result and the result itself.
