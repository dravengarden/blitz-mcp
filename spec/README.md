# Blitz MCP v2 protocol contracts

Blitz v2 uses the released **MCP 2026-07-28** stateless core, with composable
extensions built on the official SDKs. This directory is the canonical
cross-language **Blitz profile** (JSON Schema Draft 2020-12), not a replacement
for the full upstream specification or an SDK fork. It describes the wire
shapes used by the conformance fixtures and the additional local policies tested
by Blitz. It intentionally excludes compatibility handshakes, sessions, and
mandatory application-specific tools.

## Released profile

All default entrypoints use `2026-07-28/`. Requests identify the protocol
version and client capabilities in `params._meta`, while discovery is an
ordinary `server/discover` request. All normal results include
`resultType: "complete"`; alternate result shapes have their own schemas.
Extensions are negotiated separately from the protocol version.

| Schema under `2026-07-28/` | Coverage and upstream reference |
| --- | --- |
| `core.schema.json` | [Core schema (2026-07-28)](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/schema/2026-07-28/schema.json), [SEP-2575](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2575-stateless-mcp.md), resource templates, normal results, content blocks, [SEP-2549](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2549-TTL-for-list-results.md) cache hints and subscription streams |
| `skills.schema.json` | [SEP-2640](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2640-skills-extension.md), `io.modelcontextprotocol/skills`, based on the [Skills extension schema](https://github.com/modelcontextprotocol/ext-skills/blob/main/schema/beta/schema.json). The SEP is Final; the extension specification is currently Beta. |
| `discovery.schema.json` | [SEP-2127](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2127-mcp-server-cards.md), [Server Card and AI Catalog](https://github.com/modelcontextprotocol/ext-server-card/blob/main/docs/discovery.md), [Registry server.json](https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json), and [SEP-2243](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2243-http-standardization.md) routing headers |
| `mrtr.schema.json` | [SEP-2322](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2322-MRTR.md) form and URL elicitation within an `input_required` result; local continuation-claim policy |
| `tasks.schema.json` | [SEP-2663](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2663-tasks-extension.md), `io.modelcontextprotocol/tasks`; flat task creation plus status-specific polling, update and cancellation |
| `observability.schema.json` | [SEP-414](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/414-request-meta.md), [W3C Trace Context](https://www.w3.org/TR/trace-context/) and [OpenTelemetry semantic conventions](https://opentelemetry.io/docs/specs/semconv/); enum-only telemetry projection |
| `ui.schema.json` | [MCP Apps](https://github.com/modelcontextprotocol/ext-apps), `io.modelcontextprotocol/ui`, tool-to-resource links, resource-level CSP, compact structured model output |
| `security.schema.json` | [RFC 9728](https://www.rfc-editor.org/rfc/rfc9728) resource metadata, [RFC 8707](https://www.rfc-editor.org/rfc/rfc8707) resource indicators, [RFC 9207](https://www.rfc-editor.org/rfc/rfc9207) issuer check, [CIMD draft-00](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-00), [RFC 9449](https://www.rfc-editor.org/rfc/rfc9449) DPoP decoded shape and local integrity pins |

The Registry's schema publication date is independent of the MCP protocol
revision. The discovery profile is for modern Streamable HTTP remotes, not the
older transport variants accepted by the full Registry schema.

## Experimental 2027-03-30 preview

The schemas under `experimental/2027-03-30/` are work-in-progress projections,
not a claim that a future MCP release is final. No released schema depends on
them; the preview schemas may reuse unchanged released components. In
particular, sharing a type must not cause experimental methods or capabilities
to be advertised by default.

| Schema | Explicitly opted-in coverage |
| --- | --- |
| `core.schema.json` | [CIMD draft-03](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-03); [draft core](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/schema/draft/schema.json) restoration of optional `_meta` on `CreateMessageRequestParams`, `ElicitRequestFormParams`, `ElicitRequestURLParams`, `ElicitResult`, and `ListRootsResult` |
| `files.schema.json` | `io.modelcontextprotocol/files`, [File Uploads and Downloads draft](https://github.com/modelcontextprotocol/experimental-ext-file-uploads/blob/main/specification/draft/file-uploads.md): metadata-first arguments and `upload_required` |
| `interceptors.schema.json` | `io.modelcontextprotocol/interceptors`, [SEP-2624](https://github.com/modelcontextprotocol/modelcontextprotocol/pull/2624): validator/mutator descriptors and decisions |
| `events.schema.json` | `io.modelcontextprotocol/events`, [SEP-3415](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/3415-events-extension.md): event catalogs, polling and stream occurrences |
| `variants.schema.json` | `io.modelcontextprotocol/variants`, [SEP-2053](https://github.com/modelcontextprotocol/modelcontextprotocol/pull/2053): ordered variants, hints and per-request selection |
| `filesystems.schema.json` | `io.modelcontextprotocol/filesystems`, [Resource Operations strawman](https://github.com/modelcontextprotocol/experimental-ext-filesystems/blob/main/docs/proposals/resource-operations.md): stat, revision-conditional write and delete |

The variants and filesystems capability labels follow the Blitz v2 preview
plan; the upstream proposals currently use the provisional labels
`io.modelcontextprotocol/server-variants` and
`io.modelcontextprotocol/resource-operations`, respectively. Their schemas
and names may change before standardization. Preview adapters must not claim
released interoperability with these draft shapes.

The opt-in entrypoints are the Rust feature `experimental-2027-03-30`, the
TypeScript subpath `blitz-mcp/experimental/2027-03-30`, the Go package
`experimental/v20270330`, and the Python module
`blitz_mcp.experimental.v2027_03_30`. Loading the preview schema corpus in a
test does not enable the runtime extensions.

## Using these schemas

- Select named definitions using a JSON Pointer such as
  `2026-07-28/core.schema.json#/$defs/ReadResourceResult`. Root references
  select each document's principal type.
- Schema IDs under `https://blitz.example/spec/` are **local identifiers**, not
  hosted services. Resolve all relative and absolute references against the
  files in this directory. No network retrieval is necessary.
- Concrete results and named request schemas are more precise than a generic
  JSON-RPC envelope. The conformance profile does not claim every valid
  upstream message is in this subset. For example, skill URIs use the
  conventional `skill://` scheme, UI CSP allows explicit HTTPS origins only,
  and embedded stable MRTR payload shapes do not declare the draft-restored
  `_meta` field. The latter distinction is a profile check, not a protocol
  assertion that every unknown extension field is invalid.
- JSON Schema checks structure, not identity, authorization, digest equality,
  path containment, task-state transitions or byte budgets. Those are
  separately specified as executable cases in [conformance/](../conformance/).
  No abstract decoded claims or structural DPoP fixtures substitute for
  actual cryptographic verification.
- `conformance.schema.json` defines the shared fixture and digest index
  structures. It is a test data contract, not an MCP wire envelope.

From the repository root:

```sh
nix develop -c python3 tools/check_conformance.py
nix flake check --no-build
```

The historical v0.1 artifacts remain on the release branch; they are not v2
contracts.
