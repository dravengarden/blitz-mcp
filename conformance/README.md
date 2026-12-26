# Cross-language conformance fixtures

This is the shared, offline contract for the TypeScript, Rust, Go and Python
implementations of Blitz MCP v2. It consists entirely of authored synthetic
examples, with fixed times, reserved example domains, abstract authorization
outcomes and no real credentials or transcripts. The same input/output values
must be usable from any language, without a model call, network request or
runtime-specific serialization.

| Suite directory | Behavior covered |
| --- | --- |
| `skills/` | SEP-2640 frontmatter, complete raw-byte manifests, dynamic marker, lazy retrieval and integrity, origin-bound approval, list/get/directory read and private tenant views |
| `resources/` | Static and RFC 6570 routing, path and byte guards, inline/overflow boundary, standard resource links, finite TTL and authorization-scoped cache, filtered subscription notifications |
| `discovery/` | Stateless version/capability discovery, Server Card, AI Catalog, Registry, stable tool order and schema byte budget, HTTP routing header agreement |
| `mrtr/` | Form/URL requests and responses, opaque continuation state, verified claim binding and expiry |
| `tasks/` | Server-directed durable task creation, poll/update/cancel wire shapes, cooperative cancellation and terminal-state invariants |
| `observability/` | W3C trace metadata and bounded-enum, data-minimized telemetry |
| `ui/` | App HTML resources, resource CSP, URI binding and separate compact model summaries |
| `security/` | OAuth metadata, resource audience and issuer binding, step-up scopes, stable CIMD, decoded DPoP structure and hash pinning |
| `codeact/` | Error shape and text limits, catalog digest, signatures, help topics, argument refusals, program checks and runs of programs. TypeScript and Rust only |
| `experimental-2027-03-30/` | Explicit opt-in negotiation, draft-03 CIMD and restored metadata, files, interceptors, events, variants and resource operations |

## Vector format and runners

Each `<suite>/vectors.json` declares its `protocolVersion`, `experimental`
flag, fixture format `version: 1`, and a non-empty array `vectors`.
[The shared schema](../spec/conformance.schema.json) validates the envelope.
Case IDs are unique within their suite. The stable suites must not reference
experimental schemas. Runners serving production behavior must select only
the stable suites unless the preview has been explicitly opted into; the
offline checker validates **both** sets, including isolation assertions.

Every case has:

- `id` and `description`: stable identifier and short statement of intent.
- `operation`: `"schema"` for a structural assertion or a suite-qualified
  operation (for example, `"resources.cache"`).
- `input`: ordinary JSON values (including the exact message for a schema
  case) that the runner consumes.
- `expected`: a boolean for schema validity, or the expected complete
  value for a behavioral case. Compare the full value; object member order
  is immaterial and array order is significant.
- `schema`: required for a schema case, a path and named JSON Pointer
  relative to `spec/`.
- Optional `checks`: independent structural assertions on any value
  selected by a JSON Pointer rooted at the case. Each assertion specifies
  `target` (under `/input` or `/expected`), `schema`, and `valid`.

For example, this is the schema-only form:

```json
{
  "id": "cache-negative-ttl",
  "description": "Cache lifetimes cannot be negative.",
  "operation": "schema",
  "schema": "2026-07-28/core.schema.json#/$defs/ReadResourceResult",
  "input": {
    "resultType": "complete",
    "ttlMs": -1,
    "cacheScope": "public",
    "contents": []
  },
  "expected": false
}
```

Behavioral operations represent local function inputs and expected outputs.
Where a case uses `ok` / `reason`, these are bounded fixture outcomes, not
proprietary MCP methods, result discriminators or JSON-RPC error codes.
Language runners adapt them to their own SDK types. Wire objects retain the
standard MCP names and fields; the schema assertions select those objects.

### Deterministic policy choices

- Skill manifests cover every file (including `SKILL.md` and nested skills'
  files), sorted by URI. Hash **raw bytes**, including line endings, or the
  decoded bytes of resource blobs. A static manifest includes at most 512
  files and 16 MiB total. The `dynamic` marker does not confer content-bound
  approval. For a held entry, an unlisted file or mismatched digest, size
  or frontmatter requires refusing the content and refreshing approval.
- For resources, a byte budget is inclusive. The overflow fixture measures
  the full canonical tool result; above the threshold, the stored resource
  is that exact JSON, the model result contains a standard `resource_link`
  and a compact byte-count summary. The store-specific URI is supplied by
  the fixture, not imposed by Blitz. The cache time origin is receipt,
  `age < ttlMs` is fresh, and `principal` / `cachedFor` denote whole
  authorization contexts, not just usernames.
- Tool listings sort by name, and the schema budget counts the compact
  canonical serialization of each input and output schema, independent of
  description size. Subscription acknowledgements come first; subsequent
  notifications match only the acknowledged filters and carry that stream's
  JSON-RPC request ID.
- Continuation times use integer milliseconds; valid claims require
  `issuedAtMs <= nowMs < expiresAtMs`, a successful verification hook, and
  the original principal, RPC method and application name. These fixtures
  do not prescribe or implement a token format. Task cancellation is
  cooperative: a request marks cancellation pending; a worker may
  acknowledge it, or completion may win that race. No action resurrects a
  terminal task.
- Trace context is propagated separately from exported telemetry attributes.
  Only the fixed enum dimensions and values in the telemetry profile are
  recorded; unknown values map to `other` where defined, unrelated fields
  are dropped. The UI fixture keeps HTML in the resource and checks the
  canonical summary byte budget independently.
- Auth fixtures use decoded metadata and successful/failed verification-hook
  outcomes, never a live token, cryptographic proof or key. Lockfile pins
  cover exact canonical snapshots of the tool catalog, Server Card and
  skill entry; missing and unexpected pins are failures too.
- The preview fixtures use the proposed wire shapes where available and
  explicitly marked stateless projections for in-progress drafts. The
  preview gate intersects opted-in extensions with peer support; files use
  metadata-only planning and no actual upload; events deduplicate within
  one subscription; variant selection is explicit or uses the first
  advertised variant; filesystem checks operate on revision preconditions,
  not a live filesystem.

### CodeAct

TypeScript and Rust implement CodeAct, so only they run this suite. Go and Python
skip it, the offline checker validates its structure but not its outcomes, and the
published vector count excludes it.

- `registry` defines an SDK with JSON Schemas, or is the `id` of the case that
  defines it. Expectations are complete, including the text that a model reads.
- `message` is absent where a parser or a schema validator words it: for
  `syntax_error`, `unsupported_syntax` and `invalid_argument`. Only `Unrecognized
  input field` is fixed. If several arguments are invalid, an unrecognized field
  is reported first; the order of others is not fixed.
- Text lengths count Unicode code points. Names sort by code unit.
- V8 also refuses invalid regular expressions and repeated declarations when it
  compiles a program. A checker in another language may leave these to the runner.

## Canonical JSON and vector digests

`digests.json` locks the **entire canonical suite document**, including its
version, input and expected values, checks, descriptions and vector order.
For deterministic encoding in all four languages, the fixture subset uses:

1. RFC 8259 JSON values, with unique ASCII member names and non-finite
   numbers forbidden. All numbers are integers in the inclusive range
   from -9007199254740991 to 9007199254740991; fractional and exponent-form
   numbers must not occur. Strings contain valid Unicode scalar values.
2. Object keys sorted in ascending ASCII byte order at every depth; arrays
   in their original order. No whitespace between JSON tokens.
3. UTF-8 encoding, literal Unicode (no Unicode normalization), standard
   JSON string escapes for quotes, backslashes and control characters, and
   no optional escaping of slash, HTML characters or non-ASCII characters.
   Integers use base-10 minimal spelling and booleans/null use their JSON
   spellings.
4. SHA-256 of these bytes, formatted `sha256:` followed by 64 lowercase
   hexadecimal digits. There is no trailing newline in the hashed bytes.

This is the intentionally restricted `blitz-conformance-json-v1` subset,
not a general-purpose JSON canonicalization implementation. It also defines
the exact serialization used by fixtures that count application schema bytes
or hash catalog snapshots. File digests within a skill manifest are
independent of this serialization: they cover raw bytes.

The checker rejects duplicate JSON keys, unresolvable/draft-leaking schema
references, incorrect schema assertions, unexpected behavioral outcomes,
missing suites and mismatched digest indexes. It validates the schemas
locally against Draft 2020-12, including URI, URI-template and timestamp
formats. Shared public-repo hygiene patterns are imported from
`tools/check_knowledge.py` and supplemented with reserved-domain and
credential/path checks; this is a heuristic guard, not a substitute for
reviewing new fixtures for synthetic provenance.

```sh
nix develop -c python3 tools/check_conformance.py
nix develop -c python3 -m unittest discover -s conformance -v
```

After intentionally reviewing a fixture change, regenerate the lock index
only after the semantic checks pass. Keep the temporary output outside
the published scan roots:

```sh
tmp=$(mktemp)
nix develop -c python3 tools/check_conformance.py --print-digests > "$tmp" &&
  mv "$tmp" conformance/digests.json
nix develop -c python3 tools/check_conformance.py
```

## Validate a local Skills collection

```sh
nix develop -c python3 tools/check_conformance.py --skills-dir skills/
```

This additional mode walks the collection for `SKILL.md` entrypoints,
checks JSON-compatible YAML frontmatter (including name/directory agreement),
disallows symbolic links and non-regular entries, and builds each complete
SEP-2640 `Skill.resources` array using raw-byte SHA-256 and byte sizes.
For a nested skill, files are part of both its own manifest and that of its
enclosing skill. It also checks the file-count and byte limits.

A detached claim may optionally be published as
`<skill-directory>.manifest.json` alongside, not inside, the skill directory.
It is an ordinary SEP-2640 `Skill` entry (URI, frontmatter and static resources
array); the checker compares it to the generated entry, independent of
resource array ordering. No detached claim is required and no manifest is
written automatically.
