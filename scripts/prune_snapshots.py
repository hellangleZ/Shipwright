#!/usr/bin/env python3
"""Preview cleanup candidates. Only --apply removes old, terminal Shipwright snapshots."""
import argparse
import json
import subprocess
from datetime import datetime, timedelta, timezone


def kubectl(namespace, *args):
    return subprocess.check_output(["k3s", "kubectl", "-n", namespace, *args], text=True)


def terminal_snapshots(days):
    # Only explicit names from finished releases. Preserve every possible rollback target,
    # active canary, open operation and deployment referenced by a pending delivery.
    sql = """
        SELECT DISTINCT r.namespace,r.deployment_name,r.configmap_name
        FROM releases r
        WHERE r.status IN ('destroyed','failed','rolled_back','rejected','blocked')
          AND r.configmap_name<>'' AND r.updated_at::timestamptz < now() - make_interval(days=>%d)
          AND NOT EXISTS (SELECT 1 FROM releases s WHERE s.namespace=r.namespace
              AND (s.previous_release_id=r.id OR
                 (s.configmap_name=r.configmap_name AND s.id<>r.id) OR
                 (s.deployment_name=r.deployment_name AND s.status IN
                    ('deploying','waiting_approval','needs_reconciliation'))))
          AND NOT EXISTS (SELECT 1 FROM deployment_ops o
              WHERE o.namespace=r.namespace AND o.deployment_name=r.deployment_name)
          AND NOT EXISTS (SELECT 1 FROM canaries c JOIN releases s ON s.id=c.release_id
              WHERE s.namespace=r.namespace AND s.deployment_name=r.deployment_name
                AND (c.state->>'active'='true' OR c.state->>'cleanup_pending'='true'))
          AND NOT EXISTS (SELECT 1 FROM jobs WHERE state IN ('running','queued','uncertain')
              AND kind IN ('release','delivery','cleanup'))
    """ % days
    out = kubectl("cicd-platform", "exec", "shipwright-postgres-0", "--", "psql",
                  "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "shipwright", "-c", sql)
    return {tuple(line.split("|")) for line in out.splitlines()}


def unused(namespace, candidate):
    data = kubectl(namespace, "get", "deploy,rs,sts,ds,pod,job,cronjob", "-o", "json")
    return all(candidate not in json.dumps(obj.get("spec", {})) for obj in json.loads(data)["items"])


def candidates(namespace, cutoff, allowed):
    fields = "custom-columns=NAME:.metadata.name,APP:.metadata.labels.app,CREATED:.metadata.creationTimestamp,UID:.metadata.uid"
    rows = kubectl(namespace, "get", "configmaps", "-l", "managed-by=shipwright",
                   "--no-headers", "-o", fields)
    for line in rows.splitlines():
        name, app, created, uid = line.split()
        when = datetime.fromisoformat(created.replace("Z", "+00:00"))
        if when < cutoff and (namespace, app, name) in allowed and unused(namespace, name):
            yield name, app, uid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--days", type=int, default=30)
    parser.add_argument("--apply", action="store_true")
    options = parser.parse_args()
    if not 7 <= options.days <= 3650:
        parser.error("--days must be between 7 and 3650")
    cutoff = datetime.now(timezone.utc) - timedelta(days=options.days)
    allowed = terminal_snapshots(options.days)
    count = 0
    for namespace in ("shipwright-previews", "shipwright-staging", "shipwright-prod"):
        for name, app, uid in candidates(namespace, cutoff, allowed):
            if options.apply:
                if (name, app, uid) not in candidates(namespace, cutoff, terminal_snapshots(options.days)):
                    continue
                print(kubectl(namespace, "delete", "configmap", name, "--wait=false").strip())
            else:
                print("candidate", namespace, name)
            count += 1
    print("Deleted" if options.apply else "Dry run, eligible", count)


if __name__ == "__main__":
    main()
