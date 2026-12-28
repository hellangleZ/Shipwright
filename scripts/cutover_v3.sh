#!/usr/bin/env bash
# One-time v3 -> v4 cutover. Keep the old image, manifest and SQLite file until acceptance.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
ns=cicd-platform
cluster() { k3s kubectl -n "$ns" "$@"; }
source runtime/v4-images.env
unset REHEARSAL
: "${SHIPWRIGHT_IMAGE:?}" "${SHIPWRIGHT_PORTAL:?}"
database="$PWD/runtime/k8s-state/shipwright.db"
test -f "$database"
cluster get deployment cicd-control-plane -o jsonpath='{.spec.template.spec.volumes[*].name}' | grep -qw platform-state
test "$(cluster get deployment cicd-control-plane -o jsonpath='{.status.readyReplicas}')" = 1
test -z "$(cluster get deployment shipwright-worker shipwright-scheduler --ignore-not-found -o name)"
cluster rollout status statefulset/shipwright-postgres --timeout=90s
scripts/deploy_k3s.sh --check
scripts/db_job.sh migrate
backup="$PWD/runtime/cutover-$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -m 700 "$backup"
cluster get deployments cicd-control-plane cicd-portal-frontend -o json | python3 -c '
import json,sys
out=[]
for dep in json.load(sys.stdin)["items"]:
    m=dep["metadata"]
    out.append({"apiVersion":"apps/v1","kind":"Deployment","metadata":{"name":m["name"],"namespace":m["namespace"],"labels":m["labels"]},"spec":dep["spec"]})
json.dump({"apiVersion":"v1","kind":"List","items":out},sys.stdout)
' > "$backup/deployments.json"
echo "Recovery directory $backup"
export SQLITE_SNAPSHOT="$backup/preflight.db"
scripts/snapshot_v3.sh "$database" "$SQLITE_SNAPSHOT"
scripts/db_job.sh check-sqlite
if [[ "${1:-}" != "--switch" ]]; then
  echo 'Preflight completed. No writer was stopped.'
  exit 0
fi
# Restart the old writer automatically if anything fails before v4 is enabled.
restart_v3() {
  echo "Import did not complete. Re-enabling the original v3 deployment." >&2
  cluster scale deployment/cicd-control-plane --replicas=1
  cluster rollout status deployment/cicd-control-plane --timeout=120s
}
trap restart_v3 ERR
cluster scale deployment/cicd-control-plane --replicas=0
wait_for_stop() {
  local until_seconds=$((SECONDS + 120)) remaining
  while :; do
    remaining=$(cluster get pods -l app=cicd-control-plane -o name) || return 1
    [[ -n "$remaining" ]] || return 0
    if (( SECONDS >= until_seconds )); then
      echo "Timed out waiting for the v3 writer to stop" >&2
      return 1
    fi
    sleep 1
  done
}
wait_for_stop
export SQLITE_SNAPSHOT="$backup/shipwright.db"
scripts/snapshot_v3.sh "$database" "$SQLITE_SNAPSHOT"
scripts/db_job.sh import-sqlite
trap - ERR
# Do not automatically roll back after accepting v4 traffic. Inspect post-import writes first.
scripts/deploy_k3s.sh --imported
cluster create job --from=cronjob/shipwright-pg-backup "shipwright-after-cutover-$(date +%s)"
