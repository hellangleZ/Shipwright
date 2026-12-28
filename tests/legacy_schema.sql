CREATE TABLE IF NOT EXISTS repositories (
    id TEXT PRIMARY KEY,
    gitlab_project_id INTEGER UNIQUE NOT NULL,
    path_with_namespace TEXT NOT NULL,
    name TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    web_url TEXT NOT NULL DEFAULT '',
    http_url TEXT NOT NULL DEFAULT '',
    webhook_id INTEGER,
    indexed_commit_sha TEXT,
    indexed_chunks INTEGER NOT NULL DEFAULT 0,
    indexed_nodes INTEGER NOT NULL DEFAULT 0,
    indexed_edges INTEGER NOT NULL DEFAULT 0,
    indexed_at TEXT,
    deploy_image TEXT,
    deploy_port INTEGER NOT NULL DEFAULT 8000,
    health_path TEXT NOT NULL DEFAULT '/health',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mr_reviews (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id INTEGER NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    mr_iid INTEGER NOT NULL,
    title TEXT NOT NULL,
    source_branch TEXT NOT NULL DEFAULT '',
    target_branch TEXT NOT NULL DEFAULT 'main',
    commit_sha TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    web_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    verdict TEXT NOT NULL DEFAULT 'requires_approval',
    summary TEXT NOT NULL DEFAULT '',
    findings_json TEXT NOT NULL DEFAULT '[]',
    impact_json TEXT NOT NULL DEFAULT '{}',
    decision_json TEXT NOT NULL DEFAULT '{}',
    gitlab_note_id INTEGER,
    model_used TEXT NOT NULL DEFAULT '',
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ci_heals (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id INTEGER NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    pipeline_id INTEGER NOT NULL,
    job_id INTEGER,
    job_name TEXT NOT NULL DEFAULT '',
    git_ref TEXT NOT NULL DEFAULT '',
    commit_sha TEXT NOT NULL DEFAULT '',
    mr_iid INTEGER,
    status TEXT NOT NULL,
    triage_json TEXT NOT NULL DEFAULT '{}',
    root_cause TEXT NOT NULL DEFAULT '',
    failure_excerpt TEXT NOT NULL DEFAULT '',
    similar_failures_json TEXT NOT NULL DEFAULT '[]',
    fix_branch TEXT,
    fix_mr_iid INTEGER,
    fix_mr_url TEXT,
    patch_diff TEXT NOT NULL DEFAULT '',
    test_output TEXT NOT NULL DEFAULT '',
    verified INTEGER NOT NULL DEFAULT 0,
    model_used TEXT NOT NULL DEFAULT '',
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS releases (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    gitlab_project_id INTEGER NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    environment TEXT NOT NULL,
    git_ref TEXT NOT NULL,
    commit_sha TEXT NOT NULL DEFAULT '',
    mr_iid INTEGER,
    namespace TEXT NOT NULL DEFAULT '',
    deployment_name TEXT NOT NULL DEFAULT '',
    service_name TEXT NOT NULL DEFAULT '',
    configmap_name TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 1,
    previous_release_id TEXT,
    preview_url TEXT,
    status TEXT NOT NULL,
    decision_json TEXT NOT NULL DEFAULT '{}',
    approval_status TEXT NOT NULL DEFAULT 'pending',
    approved_by TEXT,
    approval_comment TEXT,
    smoke_result_json TEXT NOT NULL DEFAULT '{}',
    pod_status_json TEXT NOT NULL DEFAULT '{}',
    rollback_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS delivery_memory (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    gitlab_project_id INTEGER NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    files_json TEXT NOT NULL DEFAULT '[]',
    root_cause TEXT NOT NULL DEFAULT '',
    resolution TEXT NOT NULL DEFAULT '',
    qdrant_point_id TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS policy_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id TEXT PRIMARY KEY,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    details_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_logs(created_at DESC);

CREATE TABLE IF NOT EXISTS enterprise_users (
    id TEXT PRIMARY KEY,
    email TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'developer',
    auth_source TEXT NOT NULL DEFAULT 'local',
    password_hash TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_rbac_bindings (
    id TEXT PRIMARY KEY,
    user_email TEXT NOT NULL,
    gitlab_project_id INTEGER NOT NULL DEFAULT 0,
    role TEXT NOT NULL DEFAULT 'developer',
    can_review INTEGER NOT NULL DEFAULT 1,
    can_merge INTEGER NOT NULL DEFAULT 0,
    can_deploy_staging INTEGER NOT NULL DEFAULT 0,
    can_deploy_prod INTEGER NOT NULL DEFAULT 0,
    can_rollback INTEGER NOT NULL DEFAULT 0,
    can_manage_policy INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    UNIQUE(user_email, gitlab_project_id)
);

CREATE TABLE IF NOT EXISTS git_providers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    api_url TEXT NOT NULL,
    public_url TEXT NOT NULL DEFAULT '',
    token TEXT NOT NULL DEFAULT '',
    webhook_secret TEXT NOT NULL DEFAULT '',
    default_owner TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slo_snapshots (
    id TEXT PRIMARY KEY,
    release_id TEXT NOT NULL,
    gitlab_project_id INTEGER NOT NULL,
    environment TEXT NOT NULL,
    deployment_name TEXT NOT NULL,
    error_rate_pct REAL NOT NULL DEFAULT 0.0,
    p99_latency_ms REAL NOT NULL DEFAULT 0.0,
    prom_error_rate_pct REAL,
    breached INTEGER NOT NULL DEFAULT 0,
    consecutive_breaches INTEGER NOT NULL DEFAULT 0,
    action_taken TEXT NOT NULL DEFAULT 'none',
    detail TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sandbox_jobs (
    id TEXT PRIMARY KEY,
    gitlab_project_id INTEGER NOT NULL,
    project_path TEXT NOT NULL DEFAULT '',
    git_ref TEXT NOT NULL DEFAULT '',
    image TEXT NOT NULL,
    command TEXT NOT NULL,
    k8s_job_name TEXT NOT NULL,
    status TEXT NOT NULL,
    exit_code INTEGER NOT NULL DEFAULT 1,
    logs_tail TEXT NOT NULL DEFAULT '',
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
