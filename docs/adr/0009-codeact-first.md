# ADR 0009: CodeAct first, on a composable base

Status: accepted. Refines [ADR 0008](0008-opt-in-codeact-and-broker.md), whose
containment and read-only decisions are unchanged.

## Context

The v2 documentation led with protocol coverage. It described the previous
CodeAct engine as history while a new one shipped as an unadvertised subpath.
A host with its own transport and sandbox could not use that subpath without the
MCP SDK, the overflow store and the default runner, and copied its source instead.

## Decision

- **Position.** Blitz gives agents a large API through one small tool. The other
  modules are the base it composes with. The default `blitz-mcp` entrypoint still
  does not load CodeAct.
- **Entrypoints.** `blitz-mcp/codeact/core` holds the registry, help, validation
  and supervision, with Zod as its only dependency and no default runner.
  `blitz-mcp/codeact` adds the MCP tool, overflow and `SubprocessRunner`.
- **Admission.** An engine runs `maxConcurrent` programs and queues `maxQueued`
  requests. Beyond that it answers `busy`. A slot is held until the runner
  settles, so an abandoned program still counts.
- **Text content.** A successful result repeats its structured data as JSON text,
  as MCP recommends for older clients. `textContent: false` turns this off.
- **Containment recipe.** `bwrapSandbox` runs the default child without network or
  host file access. Tests start a fully privileged Node process inside it to show
  that the sandbox, not the language realm, denies access. CI requires them.
- **System calls and memory.** The recipe always loads a seccomp filter. It is a
  denylist: an allowlist would break whenever Node or libc adopts another call.
  Memory and process limits are optional, because they need a cgroup that the
  operator delegates and names. The library does not guess that path, since it
  would change the controllers of a cgroup that belongs to someone else. If the
  limits cannot be set, construction fails.
- **Program checks.** Parsing TypeScript in the host is a risk of its own: nested
  type arguments take exponential time, and deep nesting permanently breaks Node's
  type stripper. TypeScript checks programs in a worker thread that it replaces
  after three seconds or a crash. Rust cannot stop a thread, so its parser reads a
  limited number of tokens. Both refuse more than 256 nested brackets.
- **One child.** The Rust runner starts the same child as the TypeScript one, so
  that programs behave alike, and passes its code on the command line, so that no
  file has to be installed. The seccomp filters are shared as well.
  `tools/embed_codeact.py` copies them and CI compares them.
  Rust therefore needs Node.js at run time, but no JavaScript engine in the host.
- **Tiers.** New modules start in TypeScript or Rust. Go and Python follow the
  shared conformance corpus. New draft-protocol work is paused.

## Consequences

The text copy doubles the bytes of an inline result for a client that forwards
both forms to the model. The overflow threshold counts the data once.

A runner that never settles keeps its slot for the life of the engine. That is
intended: its resources are still in use.
