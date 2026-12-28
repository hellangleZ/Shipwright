#!/usr/bin/env bash
# Real worker and scheduler contention on an empty throwaway database inside the single-node k3s cluster.
set -euo pipefail
: "${SHIPWRIGHT_IMAGE:?set SHIPWRIGHT_IMAGE}"
export SHIPWRIGHT_IMAGE
ns=cicd-platform
run="workercheck-$(date +%s)-$RANDOM"
db="probe_${run//-/_}"
cluster() { k3s kubectl -n "$ns" "$@"; }
sql() { cluster exec -i shipwright-postgres-0 -- psql -XqAtv ON_ERROR_STOP=1 -U postgres -d "$db" "$@"; }
cleanup() {
  cluster delete deployment -l "shipwright-check=$run" --wait --ignore-not-found --timeout=120s >/dev/null || true
  cluster exec shipwright-postgres-0 -- dropdb -U postgres --if-exists --force "$db"
}
cluster exec shipwright-postgres-0 -- createdb -U postgres -O shipwright "$db"
trap cleanup EXIT
python3 - "$run" "$db" <<'PY' | cluster create -f -
import json, os, sys
run,db=sys.argv[1:]
image=os.environ['SHIPWRIGHT_IMAGE']
items=[]
for role in ('api','worker','scheduler'):
    labels={'app':run+'-'+role,'shipwright-check':run}
    container={
        'name':role,'image':image,'imagePullPolicy':'IfNotPresent',
        'command':['sh','-ec'],
        'args':['export DATABASE_URL="${DATABASE_URL%/*}/'+db+'"\nshipwright-server migrate\nexec shipwright-server '+role],
        'env':[{'name':'DATABASE_URL','valueFrom':{'secretKeyRef':{'name':'shipwright-db','key':'DATABASE_URL'}}},
               {'name':'SHIPWRIGHT_WORKER_CONCURRENCY','value':'1'}],
        'readinessProbe':{'httpGet':{'path':'/health/ready','port':8080},'periodSeconds':2,'timeoutSeconds':3}
    }
    spec={'automountServiceAccountToken':False,'containers':[container]}
    items.append({'apiVersion':'apps/v1','kind':'Deployment','metadata':{'name':labels['app'],'labels':labels},
                  'spec':{'replicas':2 if role=='scheduler' else 1,'selector':{'matchLabels':labels},
                          'template':{'metadata':{'labels':labels},'spec':spec}}})
print(json.dumps({'apiVersion':'v1','kind':'List','items':items}))
PY
for role in api worker scheduler; do cluster rollout status deployment/"$run-$role" --timeout=120s; done
cluster scale deployment/"$run-worker" --replicas=2
cluster rollout status deployment/"$run-worker" --timeout=120s
sql <<'SQL'
UPDATE schedules SET due_at=now()+interval '1 hour';
INSERT INTO jobs(id,kind,task,dedup_key,scope,actor,replay_safe,max_attempts)
SELECT 'probe-'||n,'slo','{"kind":"slo","simulate":true}'::jsonb,'probe-'||n,'probe/'||n,'qa',true,3
FROM generate_series(1,200) AS n;
INSERT INTO jobs(id,kind,task,dedup_key,scope,actor,replay_safe,max_attempts,state,attempt,owner,lease_until)
VALUES ('lost-read','slo','{"kind":"slo","simulate":true}','lost-read','lost-read','qa',true,3,'running',1,'gone',now()-interval '1 second'),
       ('lost-write','release','{}','lost-write','lost-write','qa',false,1,'running',1,'gone',now()-interval '1 second');
SQL
for ((i=0;i<45;i++)); do
  pending="$(sql -c "SELECT count(*) FROM jobs WHERE state IN ('queued','running')")"
  [[ "$pending" == "0" ]] && break
  sleep 1
done
sql -c "SELECT role,count(*) FROM process_heartbeats GROUP BY role;
SELECT kind,state,attempt,count(*),count(distinct split_part(owner,'/',1)) FROM jobs GROUP BY kind,state,attempt ORDER BY 1,2;"
[[ "$(sql -c "SELECT count(*) FROM jobs WHERE id LIKE 'probe-%' AND state='succeeded' AND attempt=1")" = 200 ]]
[[ "$(sql -c "SELECT count(DISTINCT split_part(owner,'/',1)) FROM jobs WHERE id LIKE 'probe-%'")" = 2 ]]
[[ "$(sql -c "SELECT state FROM jobs WHERE id='lost-write'")" = uncertain ]]
[[ "$(sql -c "SELECT attempt FROM jobs WHERE id='lost-read' AND state='succeeded'")" = 2 ]]
[[ "$(sql -c "SELECT count(*) FROM jobs WHERE actor='scheduler'")" = 2 ]]
echo "PASS: replicas, scheduler dedup, task distribution and expired leases"
