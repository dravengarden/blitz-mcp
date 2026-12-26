#!/usr/bin/env bash
# Build the local SDK, then run CodeAct in workerd on loopback. Nothing is deployed.
set -euo pipefail
cd "$(dirname "$0")"
(cd ../../packages/ts && npm ci && npm run build)
npm ci
npm start
