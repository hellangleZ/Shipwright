**English** · [中文](operations-v4.zh-CN.md) · [Home](../README.md)

# Operating Shipwright on k3s

Run commands from the repository root on a k3s node. The examples use namespace `cicd-platform` and node `cicd`. The supplied configuration runs one PostgreSQL instance. Its data and local backups depend on the host. A replacement pod can reuse the volume, but a lost host or disk has no automatic failover.

![The API and scheduler coordinate independent workers through PostgreSQL.](images/architecture.png)

## Deploy on k3s

Prepare Git provider access, k3s, Docker and Python 3. Replace all example addresses in [the ConfigMap](../k8s/config.yaml). Ensure the model IDs and endpoints match your providers. Prepare `cicd-auth-secret`, `cicd-auth-users`, `cicd-oauth-secret`, `cicd-gitlab-secret` and `cicd-a100-secret` using the exact `secretKeyRef` keys in [the API](../k8s/deployment.yaml) and [worker](../k8s/worker.yaml) manifests. Use a random API signing secret of at least 32 bytes. Store credentials outside Git.

```bash
k3s kubectl apply -f k8s/namespace.yaml -f k8s/rbac.yaml
scripts/install_postgres.sh
scripts/build_images.sh
source runtime/v4-images.env
scripts/deploy_k3s.sh --check
```

The installer generates separate PostgreSQL bootstrap and application credentials on first installation. Keep the PVCs and Secrets `shipwright-db` and `shipwright-postgres-init` intact. Preserve recovery credentials in your secret manager. PostgreSQL uses ClusterIP. The application connects as `shipwright` through `DATABASE_URL`.

Builds use both lockfiles and content-derived image tags. For restricted Rust dependency access, run `cargo vendor --locked --versioned-dirs /path/to/vendor` on a connected machine. Transfer the directory and run `CARGO_VENDOR_DIR=/path/to/vendor scripts/build_images.sh`. Base images, APT and npm still need network or cache access.

**New installation or v4 update.** Verify recovery options before updating. Run `scripts/deploy_k3s.sh` in the shell with the image references loaded. It runs migrations and updates workers, scheduler and API before the Portal. The API must stay ready for ten seconds. The Portal uses Recreate and host port 3000, so expect a brief interruption. Restart affected deployments after environment-only changes to Secrets or ConfigMaps.

### Upgrade to 4.3

1. Let active tasks and external writes finish. Review pending requests. Migration `0005_delivery_integrity.sql` retains records and expires approvals without a frozen artifact manifest.
2. Confirm workers can pull by digest. Docker Hub public images support digest resolution. List other anonymous HTTPS registries in `SHIPWRIGHT_OCI_REGISTRIES` as comma-separated hostnames. For private images supply `image@sha256:…` and cluster pull credentials.
3. Follow the v4 update procedure. Wait for old workers to exit before approving, retrying writes or rebuilding indexes.
4. Check each live revision and verified rollback target. Automatic rollback needs a verified snapshot from a healthy deployment. Never synthesize a verification time.
5. For uncertain operations, compare cluster and database state. Refresh status after a verified recovery. Confirm provider-side commits and comments before recording the outcome of an interrupted repair or review.

## Check readiness

```bash
k3s kubectl -n cicd-platform get deploy,sts,pvc,cronjob
k3s kubectl -n cicd-platform get pods -o wide
curl -fsS http://127.0.0.1:30080/health/ready
curl -fsS http://127.0.0.1:3000/health/ready
```

`/health/live` checks the process. `/health/ready` also checks the PostgreSQL primary and scheduler tables. The Portal uses host port 3000 and NodePort 30090. The API uses 30080. Worker and scheduler health endpoints stay inside their pods.

Review the overview for heartbeats, queued and running jobs, uncertain writes and failures over 24 hours. Instances stop counting as online after 35 seconds without a heartbeat.

## Scale workers

| Symptom | Check | Action |
| --- | --- | --- |
| No persistent queue | One worker has two default slots | Keep the default |
| Independent jobs back up | CPU, memory, provider limits, database connections | Add a replica and watch queue depth |
| Many jobs share an MR or deployment | The head job serializes the target | Inspect CI, external waits and approvals |
| Worker disappears | Scheduler, database and lease expiry | Allow reclamation and verify uncertain writes |
| Periodic checks stop | Scheduler heartbeat, SLO policy and active version | Inspect schedules and recent jobs |

```bash
# Two workers provide four slots at the default concurrency.
k3s kubectl -n cicd-platform scale deployment/shipwright-worker --replicas=2
k3s kubectl -n cicd-platform rollout status deployment/shipwright-worker
# Wait for long jobs to finish before scaling down.
k3s kubectl -n cicd-platform scale deployment/shipwright-worker --replicas=1
```

The worker manifest omits `replicas`. Kubernetes starts one by default. Autoscaling is off. Change `SHIPWRIGHT_WORKER_CONCURRENCY` in the ConfigMap, apply it and run `k3s kubectl -n cicd-platform rollout restart deployment/shipwright-worker`. Workers stop claiming jobs on shutdown and wait up to 100 seconds within a 120-second grace period. Interrupted writes may need reconciliation.

Allow up to eight database connections per API, scheduler and worker process with the supplied settings. Include temporary rollout replicas and reserve capacity for administration, migrations and backups under `max_connections=120`. Check inference and Git provider limits before increasing concurrency.

### Add nodes

1. Join nodes to the same cluster. Verify DNS, Service routing, Git access, registry access, model endpoints and storage from each node. Replace host-local bridge addresses with reachable endpoints.
2. The default build imports locally. Set `SHIPWRIGHT_REGISTRY` to an authenticated shared registry and run `scripts/build_images.sh` to push and record digests. Alternatively use `docker save` and `k3s ctr images import` on every eligible node. Make sandbox base images available there too.
3. Load `source runtime/v4-images.env`, run `scripts/deploy_k3s.sh`, scale and check `k3s kubectl -n cicd-platform get pods -l app=shipwright-worker -o wide`. Hostname spreading is best effort.
4. Workers share the PostgreSQL queue and use per-pod `emptyDir` workspaces. Scaling workers does not replicate the database or remove local volume constraints. Plan database replication, failover and off-host backup separately.

## Migrate from v3 once

Pause reviews, fixes, deployments and canary changes. Run `scripts/cutover_v3.sh` for a preflight that creates the target schema and rolls back a trial import of a consistent SQLite snapshot. Set `SQLITE_NODE` if the source node differs.

During a write freeze, run `scripts/cutover_v3.sh --switch`. This repeats preflight, stops old writers, waits for pod removal, takes the final snapshot, imports atomically, starts v4 and creates a backup job. Do not repeat a successful switch.

The importer checks SQLite integrity, table counts and an empty destination. It clears predecessor references across deployments. A previously destroyed preview with conflicting state enters `needs_reconciliation`. Workers mark it destroyed only after confirming that the Deployment, Service and pods are absent.

### Recover from an interrupted cutover

Protect `runtime/cutover-<UTC>/deployments.json`, the corresponding `shipwright.db` snapshot and the original `runtime/k8s-state/`. Never copy a running SQLite WAL database by its main file alone.

If import fails, the script attempts to restore the old API. Verify the result and identify the active writer before retrying. If import succeeded but deployment stopped, load the intended image references and resume with `scripts/deploy_k3s.sh --imported`.

After v4 accepts writes, prefer a compatible v4 recovery. Returning to v3 loses new data unless reconciled. Stop all v4 writers, back up PostgreSQL, account for new writes and external actions, then restore the saved deployments. Never serve events from both versions together.

## Verify backups

The supplied CronJob schedules `pg_dump -Fc` at 03:10 UTC. It checks archive readability, renames atomically and prunes older archives only after success. Retention is about seven days on the separate `shipwright-backups` PVC. Both local-path claims request 20 GiB. Monitor host space, failures and last successful completion.

```bash
job=shipwright-backup-$(date +%s)
k3s kubectl -n cicd-platform create job --from=cronjob/shipwright-pg-backup "$job"
k3s kubectl -n cicd-platform wait --for=condition=complete job/"$job" --timeout=1800s
k3s kubectl -n cicd-platform logs job/"$job"
scripts/verify_backup.sh
```

The verifier mounts the newest archive read-only, restores a temporary database, reports migration and core table counts, then cleans up. Compare counts with the backup time. For recovery, stop writes, preserve current state, restore to a separate target and reconcile jobs and cluster state before switching connections.

The archive contains the application database only. Protect k3s, Secrets, registries, Git hosting, Qdrant and Neo4j separately. For host loss, keep copies in another failure domain and rehearse recovery.

## Maintenance and reconciliation

```bash
source runtime/v4-images.env
scripts/verify_workers.sh
k3s kubectl -n cicd-platform exec deploy/shipwright-worker -- shipwright-server check-sandbox
scripts/prune_snapshots.py
```

Worker verification uses temporary pods and a test database. It exercises one and two workers, concurrent schedulers, 200 synthetic jobs, retry takeover and uncertain external writes. It does not test cross-host failover. The sandbox check runs passing and failing Python jobs with pytest.

Snapshot pruning lists candidates older than 30 days by default. Before `--apply`, stop concurrent publishers. The script rechecks database and workload references, retaining active, uncertain, canary, rollback and referenced configurations. Workers clean temporary workspaces and completed sandbox jobs.

For a backlog or uncertain outcome, query the queue without changing it. Compare job ID, scope and time with the provider, cluster and audit record. Retry an external write only after verifying it did not take effect.

```bash
k3s kubectl -n cicd-platform exec -i shipwright-postgres-0 -- psql -X -U postgres -d shipwright <<'SQL'
SELECT role,count(*) FROM process_heartbeats
WHERE last_seen>now()-interval '35 seconds' GROUP BY role;
SELECT id,kind,scope,state,attempt,updated_at FROM jobs
WHERE state IN ('queued','running','uncertain') ORDER BY seq LIMIT 50;
SELECT name,due_at FROM schedules;
SQL
```
