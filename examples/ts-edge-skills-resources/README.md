# Stateless edge — regional status (TypeScript)

A read-only catalog of synthetic regional service bulletins. The same Web
Standard `fetch(Request): Promise<Response>` implementation runs in an edge
Worker and in the local Node HTTP adapter. The MCP SDK builds a fresh server
for each request; there is no session affinity, KV, Durable Object, or
runtime filesystem access.

## Run locally

From the repository root:

```sh
nix develop --no-update-lock-file -c bash -eu -o pipefail -c '
  (cd packages/ts && npm ci --no-audit --no-fund && npm run build)
  cd examples/ts-edge-skills-resources
  npm ci --no-audit --no-fund
  npm run build
  npm run check
  PORT=8080 npm start
'
```

The process listens on `http://127.0.0.1:8080/mcp` (use `PORT=0` for an
ephemeral port). For a complete, credential-free build and client smoke test
with its own loopback listener, run:

```sh
nix develop --no-update-lock-file -c examples/ts-edge-skills-resources/smoke.sh
```

## Client flow

1. Fetch `/mcp/server-card` and optionally `/.well-known/ai-catalog.json`.
   They are emitted with the Blitz discovery validators; live
   `server/discover` is authoritative for RPC capabilities.
2. Negotiate `io.modelcontextprotocol/skills`. Call `skills/list`,
   `skills/get`, then lazily fetch verified
   `skill://region-status/SKILL.md` and its reference guide through
   `resources/read`. `embed-skills.mjs` embeds the authored files at build
   time and the memory provider produces their size/digest manifests.
3. Call `region_status` with `{"region":"north"}`. Its typed output
   contains the summary status and a bulletin resource URI, not the full
   report.
4. Inspect the RFC 6570 template `mem://edge/regions/{region}{?units}`.
   For example, use `mem://edge/regions/south?units=seconds` to read the
   seven-minute synthetic delay in seconds.
5. Observe SEP-2549 MCP result fields (not HTTP cache-control directives).
   The immutable bulletin and region index use
   `ttlMs: 60000, cacheScope: "public"`. The request-policy resource uses
   `ttlMs: 0, cacheScope: "private"` to demonstrate an uncached policy.
   Cache scope is not an authorization mechanism.

The test uses the public `connectHttp`, `VerifiedSkills`, and `UriTemplate`
APIs against the same TCP host launched by `npm start`. It checks cards,
Registry metadata, the pinned version, verified references, typed tool
output, resource cache hints, units, and invalid region/origin refusals.

## Worker deployment template

`src/worker.ts` exports the Fetch handler. `src/local.ts` alone imports
Node's HTTP server. `npm run build` emits the Worker entry at
`dist/src/worker.js`; the authored `wrangler.toml` points there and enables
`nodejs_compat` for the library/SDK's crypto and Buffer support. The code uses
the embedded skill provider, not the Node directory provider.

For an actual deployment, use your own configured Workers toolchain and
custom HTTPS domain; update `server.json` to the verified endpoint before
building. The card and AI Catalog are derived from that manifest (which
is also served at `/server.json`). No deployment tooling, secrets, remote
requests, or Worker account are needed by the Node smoke test.
