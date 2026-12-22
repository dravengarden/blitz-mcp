#!/usr/bin/env bash
# Run the CodeAct tests in a transient systemd service that owns a delegated cgroup.
# Arguments go to systemd-run: `--user`, or for the system manager `--uid=<user>`.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${1-}" == inside ]]; then
  own=$(sed -n 's/^0:://p' /proc/self/cgroup)
  export BLITZ_TEST_CGROUP="/sys/fs/cgroup${own%/server}"
  exec node --test test/codeact.test.mjs
fi
exec systemd-run "$@" --pipe --wait --collect --quiet \
  -p Delegate=yes -p DelegateSubgroup=server --working-directory="$PWD" \
  -E PATH="$PATH" -E BLITZ_REQUIRE_BWRAP=1 \
  "$(command -v bash)" test/cgroup.sh inside
