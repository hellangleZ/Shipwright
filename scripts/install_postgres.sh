#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cluster() { if command -v k3s >/dev/null; then k3s kubectl "$@"; else kubectl "$@"; fi; }
ns=cicd-platform
cluster get namespace "$ns" >/dev/null
if [[ -z "$(cluster -n "$ns" get secret shipwright-db --ignore-not-found -o name)" ]]; then
  if [[ -n "$(cluster -n "$ns" get pvc database-shipwright-postgres-0 --ignore-not-found -o name)" ]]; then
    echo "Existing data, restore shipwright-db from backup before continuing" >&2
    exit 1
  fi
  password="$(openssl rand -hex 32)"
  printf 'PGPASSWORD=%s\nDATABASE_URL=postgresql://shipwright:%s@shipwright-postgres.cicd-platform.svc.cluster.local:5432/shipwright\n' "$password" "$password" |
    cluster -n "$ns" create secret generic shipwright-db --from-env-file=/dev/stdin
  unset password
fi
if [[ -z "$(cluster -n "$ns" get secret shipwright-postgres-init --ignore-not-found -o name)" ]]; then
  printf 'POSTGRES_PASSWORD=%s\n' "$(openssl rand -hex 32)" |
    cluster -n "$ns" create secret generic shipwright-postgres-init --from-env-file=/dev/stdin
fi
cluster apply -f k8s/postgres.yaml
cluster -n "$ns" rollout status sts/shipwright-postgres --timeout=300s
