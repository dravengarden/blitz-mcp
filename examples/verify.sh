#!/usr/bin/env bash
# Run inside the repository's pinned Nix shell. No deployment or credentials.
set -euo pipefail
cd "$(dirname "$0")"

python3 validate_registry.py

printf '\n=== CodeAct quickstart ===\n'
./codeact-quickstart/smoke.sh

printf '\n=== CodeAct in workerd ===\n'
./codeact-workerd/smoke.sh

printf '\n=== TypeScript edge ===\n'
(
  cd ts-edge-skills-resources
  # The smoke runner also builds the locked local SDK and example.
  ./smoke.sh
  npm run check
)

printf '\n=== Rust operations ===\n'
(
  cd rust-ops-mrtr-tasks
  cargo build --locked
  cargo fmt --all -- --check
  cargo clippy --locked --all-targets -- -D warnings
  ./smoke.sh
)

printf '\n=== Go gateway ===\n'
(
  cd go-gateway-registry
  export GOFLAGS=-mod=readonly
  go mod download
  go mod verify
  test -z "$(gofmt -l .)"
  go build -o gateway .
  go vet ./...
  golangci-lint run
  ./smoke.sh
)

printf '\n=== Python Apps and A2A ===\n'
(
  cd python-apps-a2a
  uv sync --locked --all-groups
  uv build --no-sources --no-create-gitignore --out-dir dist --clear
  uv run --locked --all-groups ruff check .
  uv run --locked --all-groups ruff format --check .
  uv run --locked --all-groups basedpyright
  ./smoke.sh
)

printf '\nAll example gates passed.\n'
