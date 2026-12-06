#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# Build the pinned local SDK and edge entrypoint before exercising the TCP host.
(cd ../../packages/ts && npm ci --no-audit --no-fund && npm run build)
npm ci --no-audit --no-fund
npm run build
npm test
