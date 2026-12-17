# ADR 0008: Opt-in CodeAct and broker modules outside the v2 core

Status: accepted for v2. Supersedes
[ADR 0004](0004-sandbox-supervisor.md). Refines, and does not replace,
[ADR 0005](0005-stateless-official-sdks.md).

## Context

ADR 0004 gave v0.1 an independent supervisor, and ADR 0005 removed program
execution from v2. Two needs remain for services with large read surfaces:

- Listing every function as a tool makes `tools/list` grow with the domain and
  sends every intermediate result through the model.
- A host that fronts local servers should not start each of them only to learn
  a catalog that is fixed by the installed executable.

Neither justifies a mandatory tool surface or an execution runtime in the core.

## Decision

Provide two TypeScript modules as separate subpaths, `blitz-mcp/codeact` and
`blitz-mcp/broker`. The default entrypoint neither exports nor imports them.
They use ordinary MCP tools and resources on stateless `2026-07-28`, add no
wire method or extension and keep no protocol session. Node 24 is the minimum,
as for the rest of the package.

### CodeAct

- A registry of Zod-typed functions generates compact declarations, canonical
  examples and a `catalog_digest` on demand.
- Writes are absent by construction. The registry rejects anything not declared
  `read`, and a runner receives only the registered names. Mutations belong in
  a separate, ordinary tool with its own authorization.
- The host, not the runner, validates arguments, counts calls and enforces the
  deadline and result limit. These hold for any runner implementation.
- A large result is either stored as a private, expiring resource and returned
  as a `resource_link`, or returned whole up to a hard limit for an upstream
  broker. It is never silently truncated.
- Errors have one self-correcting shape without stack traces or the messages of
  unexpected handler exceptions.

### Containment

`CodeActRunner` is the execution boundary. Containment is the task of the
operating system or a separate V8 embedder: `workerd`, or a process under
`bwrap`, `seccomp` and cgroup limits.

In-process `node:vm` and `isolated-vm` are rejected as boundaries. Node
documents `vm` as not being a security mechanism. `isolated-vm` adds a native
addon to the host process, and an escape from either reaches that process with
its credentials and memory.

The default `SubprocessRunner` starts one process per program with an empty
environment, the Node permission model and no string code generation. Inside
that process it uses a `vm` realm solely to omit host globals. It is suited to
programs from a trusted agent. It does not block network system calls or bound
total memory, so it is not containment for hostile code. Its `wrap` option runs
the same child under an external sandbox. Static program checks improve
feedback and are not relied on for safety.

### Broker

- Discovery is keyed by the content digest of the resolved executable, its
  arguments, declared input files and the protocol version. A mutable symlink
  path is never an identity. Stored entries are verified on each read, and a
  damaged entry is a miss.
- Read or write effect and required scopes are declared by the operator. Server
  annotations are not trusted. Missing classification, missing scopes and empty
  grants deny access.
- Results over the limit are rejected. Idle processes are stopped, never while
  in use.

These are primitives. Connection, credentials and process policy remain with
the host.

## Consequences

Applications that do not import the modules are unaffected. Those that run
untrusted programs must supply and review an external runner; installing the
package does not provide one. A process per program costs startup time in
exchange for disposable state.

The modules are TypeScript only for now. They are library behavior, not part of
the shared wire contract in [spec](../../spec/README.md), so the cross-language
conformance vectors are unchanged. Ports to other languages would need shared
vectors for the error shape, help and cache key first.

An interpreter's script changes the cache key only when the operator declares
it as an input. TypeScript stripping relies on a Node API still marked
experimental, so upgrades of the pinned Node version must re-run its tests.
