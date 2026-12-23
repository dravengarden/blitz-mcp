#!/usr/bin/env bash
# Run a command in a transient systemd service that owns a delegated cgroup, and
# name that cgroup in BLITZ_TEST_CGROUP.
# Usage: in_cgroup.sh <systemd-run option>... -- <command>...
# The options are `--user`, or for the system manager `--uid=<user>`.
set -euo pipefail
if [[ "${1-}" == inside ]]; then
  shift
  own=$(sed -n 's/^0:://p' /proc/self/cgroup)
  export BLITZ_TEST_CGROUP="/sys/fs/cgroup${own%/server}"
  exec "$@"
fi
options=()
while [[ "$1" != -- ]]; do
  options+=("$1")
  shift
done
shift
exec systemd-run "${options[@]}" --pipe --wait --collect --quiet \
  -p Delegate=yes -p DelegateSubgroup=server --working-directory="$PWD" \
  -E PATH="$PATH" -E BLITZ_REQUIRE_BWRAP=1 \
  "$(command -v bash)" "$(realpath "$0")" inside "$@"
