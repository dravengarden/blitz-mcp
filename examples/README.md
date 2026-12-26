# MCP v2 reference integrations

These standalone servers compose the public Blitz MCP libraries with the
official language SDKs. Each exposes real MCP **2026-07-28** stateless HTTP and
has a local client smoke test. There is no mandatory proprietary tool catalog,
initialization handshake, persistent MCP session, live model call, or cloud
credential.

| Example | Application | Composition highlights |
| --- | --- | --- |
| [CodeAct quickstart](codeact-quickstart/) | Order totals through one tool | Read-only SDK, on-demand help, program execution and self-correcting errors over stdio |
| [CodeAct in workerd](codeact-workerd/) | Word counts through one endpoint | Portable engine, QuickJS runner and step limit in the runtime of Cloudflare Workers |
| [TypeScript edge](ts-edge-skills-resources/) | Regional service bulletins | Web Fetch handler, immutable embedded Skills, RFC 6570 templates, SEP-2549 caches, Server Card, AI Catalog, Worker deployment template |
| [Rust operations](rust-ops-mrtr-tasks/) | Reviewed staging changes and data reports | Embedded Skills, Tower overflow to `resource_link`, MRTR Form Mode, SQLite Tasks, W3C trace context |
| [Go gateway](go-gateway-registry/) | Live synthetic inventory | `embed.FS` Skills, verified routing mirrors, bounded rate-limit lanes, correlated `subscriptions/listen` notifications, Server Card and Registry |
| [Python Apps and A2A](python-apps-a2a/) | Human report and review delegation | MCP Apps HTML/CSP and compact model summary, independent MCP and A2A task identities, optional draft files and interceptors |

The examples use the local SDK source trees (npm file dependency, Cargo path
dependency, Go module replacement, uv path source). Dependency pins and locks
are committed. Build and test using the pinned repository Nix environment.

## Verify all

From the repository root:

```sh
nix develop --no-update-lock-file -c bash examples/verify.sh
```

This installs the pinned dependencies, validates every Registry manifest
against the `RegistryServer` definition in
[`spec/2026-07-28/discovery.schema.json`](../spec/2026-07-28/discovery.schema.json),
builds each example, runs its strict language checks, and executes all four
HTTP round-trip tests (including the opt-in Python preview). To run only the
manifest checks:

```sh
nix develop --no-update-lock-file -c python3 examples/validate_registry.py
```

Each directory also has a runnable `smoke.sh`. For example:

```sh
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
```

The smoke runners use loopback TCP on ephemeral ports and close their hosts;
the Rust runner uses a temporary SQLite database and restarts the server to
check persistence. Dependencies may need to be downloaded on the first
build. The smoke traffic itself is local.

## Deployment boundary

All data and workflows are authored synthetic fixtures. The unauthenticated
local hosts bind only to loopback and are not intended for exposure on
untrusted networks. Replace the sample principal, storage/admission policy,
and TLS/authentication configuration when adapting the stateful examples to
a real service. The public read-only edge sample needs no database or durable
client state.

The `server.json` files are Registry **templates**, using reserved HTTPS
example domains instead of a real deployment. Server Cards describe those
future HTTPS endpoints; local smoke clients connect to their explicitly
configured loopback URL and use live `server/discover` to negotiate
capabilities. Do not publish the placeholder URLs.

Only the Python example offers experimental **2027-03-30** shapes. Its server
and client must both opt in. As with the underlying SDK's preview adapters, the
transport envelope remains the released version; this is a draft extension
demonstration, not a claim that the future transport has shipped.
