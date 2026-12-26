# ADR 0010: A portable CodeAct engine and a QuickJS runner

Status: accepted. Extends [ADR 0009](0009-codeact-first.md); its decisions stay.

## Context

The only runner started a Node process for each program, and the engine checked programs
with `node:vm`, `node:module` and a worker thread. CodeAct could therefore not run on
Cloudflare Workers, and each program cost about 40 ms before its first line.

## Decision

- **Two more entrypoints.** `blitz-mcp/codeact/portable` has the registry, help and the engine.
  `blitz-mcp/codeact/core` adds Node's parser and type stripper to it and keeps its behavior.
  `blitz-mcp/codeact/quickjs` has `QuickJsRunner`, over the optional peer dependency
  `quickjs-wasi` at one exact version. Tests walk the imports: the new entrypoints reach no
  Node module except `node:crypto`.
- **JavaScript only.** Removing types needs a parser that is larger than the rest of the
  bundle. The portable check reads the text of a program, for forbidden names, nesting and
  unknown functions. Syntax errors come from the engine that runs it.
- **One virtual machine per program.** It evaluates the same bootstrap as the Node child,
  and only JSON text crosses its border. Heap, arguments and results are limited.
- **A program cannot catch its end.** Throwing from the interrupt callback unwinds the
  WebAssembly frames. The machine is then left to the garbage collector.
- **Two limits on computation.** The deadline reads the clock. On Workers the clock stands still
  during a computation, so the number of interrupts is limited as well.
- **Shared vectors for runs.** `codeact.run` cases must end alike in the Node child, in QuickJS and
  in Rust. They compare codes, lines and values, not the wording of an engine.

## Consequences

A computing program blocks its thread until a limit stops it. The host gives the runner a
process or Worker of its own when other work must go on.

A WebAssembly machine is a boundary for capabilities, not a replacement for the sandbox of
the process. Programs from an adversary still need the containment of ADR 0008.

Programs see small differences between the engines: QuickJS has no `Intl`, and its stack is
about 500 calls deep.

Rust has no QuickJS runner. Its child process already works wherever Rust runs.
