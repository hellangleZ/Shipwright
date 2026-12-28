#!/usr/bin/env bash
# Restore the latest local dump into a new database. Do not change the serving database.
set -euo pipefail
cluster() { k3s kubectl -n cicd-platform "$@"; }
name="shipwright-restore-check-$(date +%s)-$RANDOM"
db="verify_${name//-/_}"
cluster exec shipwright-postgres-0 -- createdb -U postgres -O shipwright "$db"
cleanup() {
  cluster delete job "$name" --ignore-not-found --wait --timeout=120s >/dev/null || true
  cluster exec shipwright-postgres-0 -- dropdb -U postgres --if-exists --force "$db"
}
trap cleanup EXIT
cluster get cronjob shipwright-pg-backup -o json | python3 -c '
import json,sys
name,db=sys.argv[1:]
job=json.load(sys.stdin)["spec"]["jobTemplate"]["spec"]
job["backoffLimit"]=0
job["ttlSecondsAfterFinished"]=900
spec=job["template"]["spec"]
c=spec["containers"][0]
c["volumeMounts"][0]["readOnly"]=True
for env in c["env"]:
    if env["name"]=="PGDATABASE":
        env["value"]=db
c["command"]=["sh","-ec", """
case "$PGDATABASE" in verify_shipwright_restore_check_*) ;; *) exit 2 ;; esac
file=$(ls -1 /backups/shipwright-*.dump | sort | tail -1)
test -n "$file" && test -s "$file"
echo "Checking $file"
pg_restore --no-owner --exit-on-error --dbname="$PGDATABASE" "$file"
psql -X -v ON_ERROR_STOP=1 -c "SELECT count(*) AS migrations FROM _sqlx_migrations WHERE success;
  SELECT (SELECT count(*) FROM repositories) AS repositories,
         (SELECT count(*) FROM releases) AS releases,
         (SELECT count(*) FROM mr_reviews) AS reviews,
         (SELECT count(*) FROM ci_heals) AS heals,
         (SELECT count(*) FROM audit_logs) AS audits,
         (SELECT count(*) FROM slo_snapshots) AS snapshots;"
"""]
print(json.dumps({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":name},"spec":job}))
' "$name" "$db" | cluster create -f -
for ((i=0;i<600;i++)); do
  state=$(cluster get job "$name" -o jsonpath='{.status.conditions[?(@.status=="True")].type}')
  case "$state" in
    *Complete*) cluster logs job/"$name"; exit 0;;
    *Failed*) cluster logs job/"$name" >&2; exit 1;;
  esac
  sleep 3
done
echo "Timed out waiting for $name" >&2
exit 1
