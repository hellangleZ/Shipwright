#!/usr/bin/env bash
# Install v4 on a fresh database or roll forward a v4 instance. Use cutover_v3.sh once for SQLite.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z "${SHIPWRIGHT_IMAGE:-}" || -z "${SHIPWRIGHT_PORTAL:-}" ]]; then
  scripts/build_images.sh
  source runtime/v4-images.env
fi
cluster() { k3s kubectl "$@"; }
ns=cicd-platform
render() {
  sed -e "s|__SHIPWRIGHT_IMAGE__|$SHIPWRIGHT_IMAGE|g" -e "s|__SHIPWRIGHT_PORTAL__|$SHIPWRIGHT_PORTAL|g" "$1"
}
if [[ "${1:-}" == "--check" ]]; then
  for part in config worker scheduler deployment k8s-frontend; do
    render "k8s/$part.yaml" | cluster apply --dry-run=server -f -
  done
  exit 0
fi
cluster apply -f k8s/namespace.yaml -f k8s/rbac.yaml
if [[ -z "$(cluster -n "$ns" get secret shipwright-db --ignore-not-found -o name)" ]]; then
  scripts/install_postgres.sh
fi
if [[ -f runtime/k8s-state/shipwright.db && "${1:-}" != "--imported" ]]; then
  if cluster -n "$ns" get deploy cicd-control-plane --ignore-not-found -o jsonpath='{.spec.template.spec.volumes[*].name}' | grep -q 'platform-state'; then
    echo 'SQLite deployment detected. Use scripts/cutover_v3.sh first.' >&2
    exit 1
  fi
fi
if [[ "${1:-}" != "--imported" ]]; then scripts/db_job.sh migrate; fi
cluster apply -f k8s/config.yaml
for part in worker scheduler deployment; do
  render "k8s/$part.yaml" | cluster apply -f -
done
for deployment in shipwright-worker shipwright-scheduler cicd-control-plane; do
  cluster -n "$ns" rollout status deploy/"$deployment" --timeout=240s
done
# The Portal binds the only host port 3000. Recreate it only after the API is stable.
render k8s/k8s-frontend.yaml | cluster apply -f -
cluster -n "$ns" rollout status deploy/cicd-portal-frontend --timeout=240s
cluster -n "$ns" get deploy
