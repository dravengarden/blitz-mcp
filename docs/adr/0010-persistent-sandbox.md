# ADR 0010: A persistent sandbox as an independent crate

Status: accepted. Refines [ADR 0004](0004-sandbox-supervisor.md) and
[ADR 0008](0008-opt-in-codeact-and-broker.md).

## Context

v2 dropped the v0.1 sandbox together with its engine. What remains,
`bwrapSandbox`, isolates one read-only program that ends with its result. Agents
that work in a shell need more: one sandbox that keeps files and background
processes over many commands, and stays usable after any of them misbehaves.

## Decision

- `blitz-sandbox` is a separate crate. It does not depend on MCP, on CodeAct or on
  another Blitz crate, and none of them loads it.
- It runs bubblewrap, a cgroup and the syscall filter of v0.1. The filter can allow
  internet sockets, because tests often need the loopback of the sandbox. There is
  no network in either case.
- A keeper process outside holds the sandbox in a systemd scope of its own. The
  limits do not depend on the caller, and the sandbox ends with the keeper.
- Each command gets its own cgroup. A deadline ends all it started and nothing else.
- The first process inside reports its state, and `open` fails if a layer is missing.
- Disk space of writable directories is measured by the keeper, because quotas need
  privileges. Beyond the limit it kills the commands and keeps the files.
- What a model can run into is reported in the result: deadline, lack of memory or
  disk space, full logs, cut output.

## Consequences

Only Linux is supported. The kernel is shared with the host, so hostile code still
needs a virtual machine. CodeAct keeps `bwrapSandbox`: its programs need
neither files nor a second command.
