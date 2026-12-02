# Sandbox & Architecture Guide

Blitz MCP isolates untrusted agent-generated TypeScript/JavaScript programs using defense-in-depth across process, syscall, network, filesystem, memory, and V8 isolate boundaries.

## Core Design Principles

1. **One Trusted Rust Core (ADR 0002)**: Ingress validation, canonical JSON / SHA-256 digests, HMAC frame authentication, authorization intersection, budget accounting, and sandbox supervision live in Rust (`blitz-core` + `blitz-sandbox`).
2. **Independent Lifecycle Supervision (ADR 0004)**: The host never trusts the guest to respect its own deadline. `blitz-supervisor` owns the cgroup v2 subtree, enforces the monotonic wall-clock timeout, reaps the entire cgroup (`cgroup.kill`), and emits a single authoritative verdict.
3. **Fail-Closed Production Mode**: `Mode::Production` runs mandatory startup self-checks (seccomp filter active, network egress denied, closure-limited filesystem mounts, cgroup delegation) before accepting any program. If any probe fails, startup fails closed — never downgrading to an unsandboxed or weaker engine.

## Execution Topology

```mermaid
sequenceDiagram
    participant C as Client / Agent
    participant S as BlitzService
    participant P as RuntimePool
    participant Sup as blitz-supervisor (cgroup v2)
    participant B as bwrap + seccomp-BPF
    participant W as workerd (runner -> program -> gateway)
    participant Br as HMAC Unix Broker
    participant H as Host Handler / WriteSession

    C->>S: tools/call read or execute
    S->>P: acquire slot + grant snapshot
    P->>Sup: spawn isolated run in delegated cgroup
    Sup->>B: exec esbuild (strip TS) then workerd
    B->>W: start 3 isolates (untrusted program isolated from secrets)
    W->>Br: signed broker RPC over mounted Unix socket
    Br->>Br: strict raw ingress + grammar + schema + budget + grant check
    Br->>H: authorized call with deadline + CallContext
    H-->>Br: bounded JSON output (or Refusal)
    Br-->>W: signed JSON reply
    W-->>Sup: nonce-authenticated terminal frame
    Sup-->>P: single verdict + cgroup.kill cleanup
    P-->>S: bounded structured MCP result
    S-->>C: MCP tool response
```

## Layer-by-Layer Isolation

### 1. Three-Isolate `workerd` Split
Inside `workerd`, untrusted agent code runs in its own V8 isolate (`program`) separated from trusted plumbing:
- **`runner` isolate**: invokes `program`, reads bounded output up to the envelope limit, and emits a nonce-stamped terminal frame so forged `console.log` lines from user code can never hijack completion.
- **`program` isolate**: receives only the generated `api` proxy (and optional top-level namespace aliases when `expose_top_level` is enabled). It has **no** filesystem APIs, **no** `process.env`, **no** raw socket/network bindings, and **no** broker secret.
- **`gateway` isolate**: holds the per-run HMAC secret and Unix-socket binding to the host broker, checks run expiry, and forwards only structured RPC envelopes.

### 2. `bubblewrap` + Minimal Tool Closures
`blitz-sandbox` resolves the exact dynamic-library closure (`ToolClosure`) of `workerd` and `esbuild` and mounts only those read-only paths into an empty user/mount/IPC/UTS/PID/network namespace (`--unshare-all`, `--cap-drop ALL`, `--die-with-parent`, `--new-session`). Host files, `/home`, `/etc` secrets, and network interfaces do not exist inside the sandbox.

### 3. Seccomp-BPF Denylist
`blitz-sandbox::seccomp` generates a BPF filter installed via `bubblewrap --seccomp` that blocks dangerous syscalls (network sockets other than AF_UNIX, `ptrace`, `mount`, `bpf`, `io_uring`, `userfaultfd`, keyring/namespace escapes, etc.). On startup, `Runtime::start` verifies via `/proc/self/status` (`SeccompFilters`) inside the sandbox that the filter is active.

### 4. `blitz-supervisor` & Delegated Cgroup v2
`blitz-supervisor` (built as a zero-dependency static musl binary via `.#blitz-supervisor-static`) manages a per-run cgroup v2 directory under the delegated user slice:
- Enforces `memory.max`, `memory.swap.max = 0`, `pids.max`, and monotonic wall-clock timeout.
- Supports **cooperative early cancellation**: when an MCP client sends `notifications/cancelled`, the host signals the run's `AtomicBool` cancel flag, aborts in-flight waiting, and triggers immediate cgroup termination.
- Always tears down the entire cgroup (`cgroup.kill`) before returning its single verdict so backgrounded timers or helper processes can never outlive a run.

### 5. Concurrent `RuntimePool`
For multi-request servers, `blitz_sandbox::pool::RuntimePool` bounds concurrent sandbox executions with a FIFO semaphore (`PoolConfig { max_concurrent, queue_timeout, ... }`), applies wait time against the caller's deadline, and rejects overload deterministically with `capacity` (`retryable: true`).

### 6. Strict Raw Ingress & Budgets (`blitz-core`)
Every broker call passes through `blitz_core::ingress` before reaching your handler:
- Rejects duplicate keys, lone UTF-16 surrogates, invalid UTF-8, nesting depth > 64, undeclared numbers, `-0`, integers outside `int53` (`±(2^53 - 1)`), and malformed decimal strings.
- Computes RFC 8785 (JCS) canonical JSON and `sha256:` digests identical across Rust, TypeScript, Python, and Go.
- Enforces per-run call counts, per-reply byte caps, aggregate broker traffic limits, and `Settlement` accounting for handlers whose outcome is uncertain (`Unknown` / `PendingUntil`).
