#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${DATABASE_URL:?set a local PostgreSQL connection URI}"
export CICD_DEV_WORKSPACE_ROOT="${CICD_DEV_WORKSPACE_ROOT:-$PWD/runtime/workspaces}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --locked
binary="$CARGO_TARGET_DIR/debug/shipwright-server"
"$binary" migrate
pids=()
stop_roles() {
  for pid in "${pids[@]}"; do kill -TERM "$pid" 2>/dev/null || true; done
  wait || true
}
trap stop_roles EXIT INT TERM
SHIPWRIGHT_BIND_ADDR=127.0.0.1:8081 "$binary" worker & pids+=($!)
SHIPWRIGHT_BIND_ADDR=127.0.0.1:8082 "$binary" scheduler & pids+=($!)
SHIPWRIGHT_BIND_ADDR=127.0.0.1:8080 "$binary" api & pids+=($!)
wait "${pids[2]}"
