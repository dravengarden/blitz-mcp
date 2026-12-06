#!/bin/sh
# CI entrypoint, using the exact repository toolchain and referee lockfile.
set -eu
cd "$(dirname "$0")/.."
exec nix develop --no-update-lock-file -c python3 tools/run_official_conformance.py "$@"
