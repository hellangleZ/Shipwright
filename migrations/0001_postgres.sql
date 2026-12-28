CREATE TABLE repositories (
    id TEXT PRIMARY KEY,
    gitlab_project_id BIGINT UNIQUE NOT NULL,
    path_with_namespace TEXT NOT NULL,
    name TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    web_url TEXT NOT NULL DEFAULT '',
    http_url TEXT NOT NULL DEFAULT '',
    webhook_id BIGINT,
    indexed_commit_sha TEXT,
    indexed_chunks BIGINT NOT NULL DEFAULT 0,
    indexed_nodes BIGINT NOT NULL DEFAULT 0,
    indexed_edges BIGINT NOT NULL DEFAULT 0,
    indexed_at TEXT,
    deploy_image TEXT,
    deploy_port BIGINT NOT NULL DEFAULT 8000,
    health_path TEXT NOT NULL DEFAULT '/health',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE mr_reviews (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id BIGINT NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    mr_iid BIGINT NOT NULL,
    title TEXT NOT NULL,
    source_branch TEXT NOT NULL DEFAULT '',
    target_branch TEXT NOT NULL DEFAULT 'main',
    commit_sha TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    web_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    verdict TEXT NOT NULL DEFAULT 'requires_approval',
    summary TEXT NOT NULL DEFAULT '',
    findings JSONB NOT NULL DEFAULT '[]',
    impact JSONB NOT NULL DEFAULT '{}',
    decision JSONB NOT NULL DEFAULT '{}',
    gitlab_note_id BIGINT,
    model_used TEXT NOT NULL DEFAULT '',
    duration_ms BIGINT NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE ci_heals (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id BIGINT NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    pipeline_id BIGINT NOT NULL,
    job_id BIGINT,
    job_name TEXT NOT NULL DEFAULT '',
    git_ref TEXT NOT NULL DEFAULT '',
    commit_sha TEXT NOT NULL DEFAULT '',
    mr_iid BIGINT,
    status TEXT NOT NULL,
    triage JSONB NOT NULL DEFAULT '{}',
    root_cause TEXT NOT NULL DEFAULT '',
    failure_excerpt TEXT NOT NULL DEFAULT '',
    similar_failures JSONB NOT NULL DEFAULT '[]',
    fix_branch TEXT,
    fix_mr_iid BIGINT,
    fix_mr_url TEXT,
    patch_diff TEXT NOT NULL DEFAULT '',
    test_output TEXT NOT NULL DEFAULT '',
    verified BOOLEAN NOT NULL DEFAULT false,
    model_used TEXT NOT NULL DEFAULT '',
    duration_ms BIGINT NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE releases (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id BIGINT NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    environment TEXT NOT NULL,
    git_ref TEXT NOT NULL,
    commit_sha TEXT NOT NULL DEFAULT '',
    mr_iid BIGINT,
    namespace TEXT NOT NULL DEFAULT '',
    deployment_name TEXT NOT NULL DEFAULT '',
    service_name TEXT NOT NULL DEFAULT '',
    configmap_name TEXT NOT NULL DEFAULT '',
    revision BIGINT NOT NULL DEFAULT 1,
    previous_release_id TEXT,
    preview_url TEXT,
    status TEXT NOT NULL,
    decision JSONB NOT NULL DEFAULT '{}',
    approval_status TEXT NOT NULL DEFAULT 'pending',
    approved_by TEXT,
    approval_comment TEXT,
    smoke_result JSONB NOT NULL DEFAULT '{}',
    pod_status JSONB NOT NULL DEFAULT '{}',
    rollback_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE delivery_memory (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    gitlab_project_id BIGINT NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    files TEXT[] NOT NULL DEFAULT '{}',
    root_cause TEXT NOT NULL DEFAULT '',
    resolution TEXT NOT NULL DEFAULT '',
    qdrant_point_id TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE policy_settings (
    key TEXT PRIMARY KEY,
    value_json JSONB NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE audit_logs (
    id TEXT PRIMARY KEY,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    details JSONB NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX idx_audit_created ON audit_logs(created_at DESC);

CREATE TABLE enterprise_users (
    id TEXT PRIMARY KEY,
    email TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'developer',
    auth_source TEXT NOT NULL DEFAULT 'local',
    password_hash TEXT NOT NULL DEFAULT '',
    is_active BOOLEAN NOT NULL DEFAULT true,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE repo_rbac_bindings (
    id TEXT PRIMARY KEY,
    user_email TEXT NOT NULL,
    gitlab_project_id BIGINT NOT NULL DEFAULT 0,
    role TEXT NOT NULL DEFAULT 'developer',
    can_review BOOLEAN NOT NULL DEFAULT true,
    can_merge BOOLEAN NOT NULL DEFAULT false,
    can_deploy_staging BOOLEAN NOT NULL DEFAULT false,
    can_deploy_prod BOOLEAN NOT NULL DEFAULT false,
    can_rollback BOOLEAN NOT NULL DEFAULT false,
    can_manage_policy BOOLEAN NOT NULL DEFAULT false,
    updated_at TEXT NOT NULL,
    UNIQUE(user_email, gitlab_project_id)
);

CREATE TABLE git_providers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    api_url TEXT NOT NULL,
    public_url TEXT NOT NULL DEFAULT '',
    token TEXT NOT NULL DEFAULT '',
    webhook_secret TEXT NOT NULL DEFAULT '',
    default_owner TEXT NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE slo_snapshots (
    id TEXT PRIMARY KEY,
    release_id TEXT NOT NULL,
    gitlab_project_id BIGINT NOT NULL,
    environment TEXT NOT NULL,
    deployment_name TEXT NOT NULL,
    error_rate_pct DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    p99_latency_ms DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    prom_error_rate_pct DOUBLE PRECISION,
    breached BOOLEAN NOT NULL DEFAULT false,
    consecutive_breaches BIGINT NOT NULL DEFAULT 0,
    action_taken TEXT NOT NULL DEFAULT 'none',
    detail TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE sandbox_jobs (
    id TEXT PRIMARY KEY,
    gitlab_project_id BIGINT NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    git_ref TEXT NOT NULL DEFAULT '',
    image TEXT NOT NULL,
    command TEXT NOT NULL,
    k8s_job_name TEXT NOT NULL,
    status TEXT NOT NULL,
    exit_code BIGINT NOT NULL DEFAULT 1,
    logs_tail TEXT NOT NULL DEFAULT '',
    duration_ms BIGINT NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
