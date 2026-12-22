<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg" />
  <img alt="Blitz MCP" src="assets/logo-light.svg" width="480" />
</picture>

<p><strong>Give agents a large API through one small MCP tool.</strong></p>

<p>
  <a href="https://dravengarden.github.io/blitz-mcp/">Website</a> ·
  <a href="docs/guides/quickstart.md">Quickstart</a> ·
  <a href="docs/INDEX.md">Documentation</a> ·
  <a href="examples/README.md">Examples</a>
</p>

<p>
  <a href="https://github.com/dravengarden/blitz-mcp/actions/workflows/ci.yml"><img src="https://github.com/dravengarden/blitz-mcp/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/MCP-2026--07--28-0ea5e9" alt="MCP 2026-07-28" />
</p>

</div>

An MCP server usually lists every function as a tool, and every result passes
through the model. With Blitz you register typed functions once. The model
sees one tool, reads the declarations it needs, and sends a short program that
fetches, filters and combines the data. Only the answer enters its context.

## Try it

You need Git and [Nix](https://nixos.org/download/) with flakes. No API key or model is used.

```sh
git clone https://github.com/dravengarden/blitz-mcp && cd blitz-mcp
nix develop -c examples/codeact-quickstart/smoke.sh
```

The [server](examples/codeact-quickstart/server.mjs) is 43 lines. This is its core:

```ts
const registry = new NamespaceRegistry({
  root: "shop",
  namespaces: {
    orders: {
      description: "Customer orders",
      methods: {
        list: readMethod({
          effect: "read",
          summary: "List orders, oldest first",
          input: z.object({ region: z.enum(["north", "south", "west"]).optional() }),
          output: z.array(z.object({ id: z.number(), region: z.string(), cents: z.number() })),
          example: 'return (await shop.orders.list({ region: "north" })).length',
          handler: ({ region }) => orders.filter((o) => !region || o.region === region),
        }),
      },
    },
  },
});
const codeact = new CodeAct({ registry, overflow: { mode: "inline_bounded" } });
registerCodeActTool(server, "shop_read", codeact, { description, resolve });
```

The model can then send this program. The 500 orders are 20,227 bytes of JSON;
the model reads a 45-byte answer.

```ts
const totals: Record<string, number> = {};
for (const { region, cents } of await shop.orders.list())
  totals[region] = (totals[region] ?? 0) + cents;
return totals; // {"north":241271,"south":240250,"west":239529}
```

A mistake returns a correction instead of a stack trace: `regoin` answers with the
valid fields, the expected signature and ``Did you mean `region`?``.

## Install

| Language | Command |
| --- | --- |
| TypeScript, Node 24+ | `npm install https://github.com/dravengarden/blitz-mcp/releases/download/v2.1.0/blitz-mcp-2.1.0.tgz zod@4.6.7` |
| Rust 1.95+ | `cargo add blitz-mcp --git https://github.com/dravengarden/blitz-mcp --tag v2.1.0` |
| Go 1.25+ | `go get github.com/dravengarden/blitz-mcp/sdk/go@v0.2.0` |
| Python 3.12+ | `pip install https://github.com/dravengarden/blitz-mcp/releases/download/v2.1.0/blitz_mcp-2.1.0-py3-none-any.whl` |

Blitz is not on npm, crates.io or PyPI yet. Do not install a `blitz-mcp` package from there.

## What it saves

Context for one two-call reporting task over a 14-tool catalog:

<!-- evidence:table -->
| Presentation | Context bytes |
| --- | ---: |
| One tool per function | 8,885 |
| Programmatic tool calling in the client | 8,579 |
| Skills over MCP | 2,867 |
| Tool search in the client | 2,061 |
| **CodeAct** | **1,633** |
<!-- /evidence:table -->

These are bytes from a [deterministic model](benchmarks/README.md) with synthetic data, not tokens
measured with a real model. Client-side tool search comes close to CodeAct here. CodeAct gains
most when results are large or a task needs several calls, and little for a few small tools.

## Modules

Use CodeAct alone or with any of these. They extend the official MCP SDKs without a fork.

| You need | Module |
| --- | --- |
| A large read API | `codeact` (TypeScript) |
| Large results and reference data | `resources`, `skills` |
| Long work and human input | `tasks`, `mrtr`, `ui` |
| Safety and operations | `security`, `observability`, `discovery` |
| A client | `client` |

TypeScript and Rust are the primary SDKs. Go and Python are kept conformant, but new modules
do not reach them first. Drafts of MCP 2027-03-30 are behind
[explicit opt-in entrypoints](knowledge/frontier-2027-03-30.md).

## Limits

- **Clients must support MCP 2026-07-28.** There is no `initialize` handshake or session fallback.
- **CodeAct programs only read.** Expose a write as an ordinary tool with its own authorization.
- **The default runner is not a sandbox for hostile code.** On Linux, `bwrapSandbox` removes network
  and host file access, filters system calls and can limit memory per program. It still shares the
  host kernel; for programs from an adversary use a VM.
  See [ADR 0008](docs/adr/0008-opt-in-codeact-and-broker.md).
- **Authentication, storage and consent stay with your host.** Read
  [supply-chain and auth](knowledge/supply-chain-and-auth.md) before exposing a server.

## More

[Architecture](docs/guides/architecture.md) ·
[Knowledge base](knowledge/INDEX.md) ·
[Agent Skills](docs/skills.md) ·
[Contributing](CONTRIBUTING.md) ·
[v0.1 archive](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)

[Apache License 2.0](LICENSE)
