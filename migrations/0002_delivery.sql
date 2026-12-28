-- Only one current release per physical deployment. A pending attempt is never current.
CREATE UNIQUE INDEX release_revision ON releases(gitlab_project_id, namespace, deployment_name, revision);
CREATE UNIQUE INDEX current_release ON releases(namespace, deployment_name)
  WHERE status IN ('live','healthy','degraded');
CREATE INDEX release_history ON releases(gitlab_project_id, environment, created_at DESC);
CREATE INDEX release_recent ON releases(created_at DESC);
CREATE INDEX review_recent ON mr_reviews(gitlab_project_id, created_at DESC);
CREATE INDEX review_commit ON mr_reviews(gitlab_project_id, mr_iid, commit_sha);
CREATE INDEX heal_recent ON ci_heals(gitlab_project_id, created_at DESC);
CREATE INDEX heal_pipeline ON ci_heals(gitlab_project_id,pipeline_id,job_id);
CREATE INDEX memory_recent ON delivery_memory(kind, created_at DESC);
CREATE INDEX slo_recent ON slo_snapshots(created_at DESC);
CREATE INDEX sandbox_recent ON sandbox_jobs(created_at DESC);
CREATE UNIQUE INDEX user_email_normalized ON enterprise_users(lower(email));
CREATE UNIQUE INDEX binding_email_normalized ON repo_rbac_bindings(lower(user_email),gitlab_project_id);

CREATE TABLE deployment_ops (
  namespace TEXT NOT NULL, deployment_name TEXT NOT NULL, operation TEXT NOT NULL,
  release_id TEXT NOT NULL REFERENCES releases(id), kind TEXT NOT NULL,
  expires_at TIMESTAMPTZ NOT NULL, PRIMARY KEY(namespace,deployment_name)
);
CREATE TABLE release_artifacts (
  release_id TEXT PRIMARY KEY REFERENCES releases(id), manifest JSONB NOT NULL,
  verified_at TIMESTAMPTZ
);
CREATE TABLE canaries (
  release_id TEXT PRIMARY KEY REFERENCES releases(id), state JSONB NOT NULL,
  manifest JSONB NOT NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE VIEW release_view AS
 SELECT r.id,r.repo_id,r.gitlab_project_id,r.project_path,r.environment,r.git_ref,r.commit_sha,r.mr_iid,
    r.namespace,r.deployment_name,r.service_name,r.configmap_name,r.revision,r.previous_release_id,r.preview_url,
    r.status,r.decision,r.approval_status,r.approved_by,r.approval_comment,
    CASE WHEN c.state IS NULL THEN r.smoke_result ELSE r.smoke_result || jsonb_build_object('canary',c.state) END AS smoke_result,
    r.pod_status,r.rollback_reason,r.created_at,r.updated_at
 FROM releases r LEFT JOIN canaries c ON c.release_id=r.id;
CREATE TABLE slo_counters (
  release_id TEXT PRIMARY KEY REFERENCES releases(id), policy JSONB NOT NULL, breaches BIGINT NOT NULL,
  sampled_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE ephemeral_state (
  kind TEXT NOT NULL, id TEXT NOT NULL, expires_at TIMESTAMPTZ NOT NULL, PRIMARY KEY(kind,id)
);
CREATE INDEX state_expiry ON ephemeral_state(expires_at);
CREATE TABLE code_indexes (
  project_id BIGINT PRIMARY KEY, version TEXT NOT NULL, indexed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE imported_sources (
  name TEXT PRIMARY KEY, counts JSONB NOT NULL, imported_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE jobs (
  seq BIGSERIAL PRIMARY KEY, id TEXT UNIQUE NOT NULL, kind TEXT NOT NULL, task JSONB NOT NULL,
  dedup_key TEXT NOT NULL UNIQUE, scope TEXT NOT NULL, actor TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','running','succeeded','failed','uncertain')),
  owner TEXT, attempt INTEGER NOT NULL DEFAULT 0, max_attempts INTEGER NOT NULL,
  replay_safe BOOLEAN NOT NULL, lease_until TIMESTAMPTZ,
  available_at TIMESTAMPTZ NOT NULL DEFAULT now(), result JSONB, last_error TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(), updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX job_ready ON jobs(available_at,seq) WHERE state='queued';
CREATE INDEX job_expiring ON jobs(lease_until) WHERE state='running';
CREATE INDEX job_scope_order ON jobs(scope,seq) WHERE state IN ('queued','running');
CREATE UNIQUE INDEX job_scope_owner ON jobs(scope) WHERE state='running';
CREATE INDEX jobs_actor ON jobs(actor,seq DESC);
CREATE TABLE schedules (name TEXT PRIMARY KEY, due_at TIMESTAMPTZ NOT NULL DEFAULT now());
INSERT INTO schedules(name) VALUES ('slo'), ('maintenance');
CREATE TABLE process_heartbeats (
  id TEXT PRIMARY KEY, role TEXT NOT NULL, last_seen TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE deployment_attempts (
  operation TEXT PRIMARY KEY, release_id TEXT NOT NULL REFERENCES releases(id),
  kind TEXT NOT NULL, actor TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'running',
  detail JSONB NOT NULL DEFAULT '{}', started_at TIMESTAMPTZ NOT NULL DEFAULT now(), finished_at TIMESTAMPTZ
);
CREATE INDEX attempts_release ON deployment_attempts(release_id,started_at DESC);
CREATE INDEX jobs_finished ON jobs(updated_at) WHERE state IN ('failed','succeeded');


ALTER TABLE slo_snapshots ALTER COLUMN p99_latency_ms DROP NOT NULL;
ALTER TABLE slo_snapshots ADD COLUMN probe_max_ms DOUBLE PRECISION;
ALTER TABLE slo_snapshots ADD COLUMN request_samples BIGINT;

CREATE TABLE retired_indexes(
    project_id BIGINT NOT NULL, version TEXT NOT NULL, eligible_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY(project_id, version)
);
