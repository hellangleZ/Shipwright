#!/usr/bin/env bash
# Run schema migration, offline validation or the one-time cutover import.
set -euo pipefail
cd "$(dirname "$0")/.."
cluster() { if command -v k3s >/dev/null; then k3s kubectl "$@"; else kubectl "$@"; fi; }
mode="${1:?migrate, check-sqlite or import-sqlite}"
case "$mode" in migrate|check-sqlite|import-sqlite) ;; *) exit 2;; esac
: "${SHIPWRIGHT_IMAGE:?set SHIPWRIGHT_IMAGE to a built version}"
export SHIPWRIGHT_IMAGE
name="shipwright-$mode-$(date +%s)-$RANDOM"
ns=cicd-platform
python3 - "$mode" "$name" <<'PY' | cluster create -f -
import sys, os, json
mode,name=sys.argv[1:]
container={
    'name':'database', 'image':os.environ['SHIPWRIGHT_IMAGE'], 'imagePullPolicy':'IfNotPresent',
    'args':[mode],'env':[{'name':'DATABASE_URL','valueFrom':{'secretKeyRef':{'name':'shipwright-db','key':'DATABASE_URL'}}}],
    'securityContext':{'runAsNonRoot':True,'runAsUser':10001,'allowPrivilegeEscalation':False}
}
if os.environ.get('REHEARSAL')=='1':
    container.update(command=['sh','-ec'],args=['export DATABASE_URL="${DATABASE_URL%/*}/shipwright_rehearsal"\nexec shipwright-server '+mode])
spec={'containers':[container],'restartPolicy':'Never','automountServiceAccountToken':False}
if mode!='migrate':
    snapshot=os.environ['SQLITE_SNAPSHOT']
    assert snapshot.startswith('/') and os.path.isfile(snapshot), 'set SQLITE_SNAPSHOT to an existing local snapshot'
    spec['nodeSelector']={'kubernetes.io/hostname':os.environ.get('SQLITE_NODE','cicd')}
    spec['volumes']=[{'name':'source','hostPath':{'type':'File','path':snapshot}}]
    container['volumeMounts']=[{'name':'source','mountPath':'/tmp/source.db','readOnly':True}]
    container['env'].append({'name':'CICD_DB_PATH','value':'/tmp/source.db'})
print(json.dumps({'apiVersion':'batch/v1','kind':'Job','metadata':{'name':name,'namespace':'cicd-platform'},
                  'spec':{'backoffLimit':0,'ttlSecondsAfterFinished':3600,'activeDeadlineSeconds':600,
                          'template':{'spec':spec}}}))
PY
for ((i=0;i<200;i++)); do
  state=$(cluster -n "$ns" get job "$name" -o jsonpath='{.status.conditions[?(@.status=="True")].type}')
  case "$state" in
    *Complete*) cluster -n "$ns" logs job/"$name"; exit 0;;
    *Failed*) cluster -n "$ns" logs job/"$name" >&2; exit 1;;
  esac
  sleep 3
done
echo "Timed out waiting for $name" >&2
exit 1
