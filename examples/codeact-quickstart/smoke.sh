#!/usr/bin/env bash
# Build the local SDK, then run the quickstart. No model, network service or key.
set -euo pipefail
cd "$(dirname "$0")"
(cd ../../packages/ts && npm ci && npm run build)
npm ci
npm start
