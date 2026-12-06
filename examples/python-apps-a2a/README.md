# Report Apps, A2A handoff, and opt-in draft files (Python)

A standalone Python 3.12+ async package. The MCP server exposes a synthetic
quality report, a Skill describing the workflow, and a task that requests a
separate local review agent. Both HTTP interfaces run on loopback, with
distinct protocol metadata and task namespaces. No agent/model calls leave
the local host.

## Run and verify

From the repository root:

```sh
nix develop --no-update-lock-file -c bash -eu -o pipefail -c '
  cd examples/python-apps-a2a
  uv sync --locked --all-groups
  uv build --no-sources --out-dir dist
  uv run --locked --all-groups ruff check .
  uv run --locked --all-groups ruff format --check .
  uv run --locked --all-groups basedpyright
  uv run --locked python -m report_demo --port 8080
'
```

The executable prints the MCP endpoint, `http://127.0.0.1:8080/mcp`.
Use `--port 0` for an ephemeral port. The normal startup does not import
the draft extension module or register the upload route.

```sh
nix develop --no-update-lock-file -c examples/python-apps-a2a/smoke.sh
```

The smoke suite launches the actual Uvicorn server in separate stable and
preview subprocesses and asserts HTTP client behavior. The source
distribution includes the Registry template; the installed package includes
the authored HTML and Skills assets.

## MCP Apps and the review boundary

The MCP client discovers `io.modelcontextprotocol/ui`, Skills and Tasks.
It can load a verified `skill://report-review/SKILL.md` using the published
file manifest.

The `show_report` tool has `_meta.ui.resourceUri` referring to
`ui://reports/quality.html`. Its **model track** is a bounded
`structuredContent` summary with aggregate `records` and `flagged` counts,
plus short text. The **human track** is obtained independently via
`resources/read` with MIME type `text/html;profile=mcp-app`. The HTML
includes a table and native interactive disclosure; its resource metadata
contains explicit empty CSP origin allowlists for connections, frames,
other resources, and base URIs. The host is responsible for sandboxing
the app. No HTML or external scripts are included in model output.

The ordinary JSON counts resource is `mem://reports/summary`.
To delegate a review, negotiate `io.modelcontextprotocol/tasks` and call
`start_review`. A server-owned worker coordinates the handoff:

```text
MCP client -> tools/call start_review -> MCP task registry (MCP taskId)
                                       |
                                       v
                               Reviewer (typed app boundary)
                                       |
                                       v
                           A2A agent /a2a (A2A task id)
                                       |
                                       v
                         bounded review artifact -> MCP task result
```

- `a2a.py` implements a minimal deterministic local peer using the
  [A2A 1.0 JSON-RPC binding](https://a2a-protocol.org/v1.0.1/specification/):
  its card is at `/.well-known/agent-card.json` and advertises
  `/a2a` on the configured origin. The client verifies the advertised
  interface against that origin, sends `A2A-Version: 1.0`, and uses
  `SendMessage` with the small aggregate counts data part. The peer
  immediately supplies a completed task with a review artifact;
  `GetTask` retrieves this separate peer task. This is an intentionally
  bounded example of those two operations, not a full A2A SDK or agent
  hosting implementation.
- MCP remains responsible for tools, resources, Skills, UI and its own
  task lifecycle. Only the validated aggregate counts cross the
  application-owned A2A boundary. The worker validates the correlated
  response and completes the original MCP task with a compact result.
  The A2A task ID is labeled `a2aTaskId`, never reused as an MCP `taskId`.
  The peer receives neither HTML, MCP request metadata, resource URIs,
  nor credentials. Local task cancellation is not implicit authority
  to cancel another agent's task.

The smoke test checks both kinds of discovery, the UI CSP and summary
separation, verified Skills, the actual peer artifact, and rejection of
cross-protocol task IDs/methods.

## Explicit experimental 2027-03-30 projection

To enable the separate files/interceptors example, pass `--preview` to the
server:

```sh
nix develop --no-update-lock-file -c bash -c '
  cd examples/python-apps-a2a
  uv run --locked python -m report_demo --port 8080 --preview
'
```

The client independently imports
`blitz_mcp.experimental.v2027_03_30` and constructs a
`PreviewClient(..., preview=True, requested_extensions={FILES, INTERCEPTORS})`.
Both extensions must be negotiated for the upload tool. Stable peers never
discover the experimental tool. These are draft projection types on the
released SDK transport, rather than a new default MCP protocol revision.

1. Read `interceptors/list`. The local validator rejects invalid labels;
   the mutator normalizes accepted ones to trimmed lowercase. Validators
   execute before mutators irrespective of their registration order.
   The descriptors are not downloadable executable code.
2. Call `import_note` with a short label and metadata for exactly one
   nonempty UTF-8 text file (max 4 KiB): its ID, MIME type, byte size and
   base64url SHA-256 digest. No inline `data` is accepted.
3. Receive `resultType: "upload_required"`, a relative PUT path and
   `credentials: "omit"`. Check that the path is an issued local
   `/uploads/<ticket>` target. Send bytes out of band using a separate
   no-credentials client on the trusted origin without redirects.
4. Echo the unchanged arguments and opaque `requestState` to the tool.
   It verifies its continuation binding and the uploaded file's exact
   size/digest, returns only byte/line counts and the normalized label,
   and consumes the ticket. Incomplete, changed, oversized or corrupted
   uploads and replays fail closed. Tickets are bounded to 32 entries and
   expire after 60 seconds.

The preview smoke client performs the real PUT and subsequent RPC, checks
the validator/mutator, rejects a wrong digest and changed arguments, and
verifies no uploaded text is returned. No cloud blob store or external
upload authorization is used.

## Adaptation

The local peer and upload store are process-local, bounded and available
only in the synthetic loopback workspace. For hosting, use an authenticated
peer with trusted interface discovery, independent A2A lifecycle policy,
persisted application work where necessary, and protected TTL-limited
upload targets. The UI host must enforce its sandbox. The `server.json`
remote is a reserved HTTPS deployment placeholder, not the live local
endpoint.
