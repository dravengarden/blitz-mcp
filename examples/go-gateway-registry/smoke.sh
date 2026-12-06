#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
go test -mod=readonly -race -count=1 -v ./...
