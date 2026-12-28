mod a100;
mod activity;
mod auth;
mod coding_agent;
mod config;
mod db;
mod import;
mod inference;
mod jobs;
mod language;
mod model_api;
mod operations;
mod protocol;
mod queue;
use jobs::{dispatch, Action, Task};
mod decision_gate;
mod deployer;
mod enterprise;
mod git_provider;
mod github;
mod gitlab;
mod graph;
mod healer;
mod issue_coder;
mod k8s;
mod k8s_job_runner;
mod memory;
mod models;
mod release_store;
mod reviewer;
mod sandbox;
mod slo_watchdog;
mod traffic;

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::cors::{Any, CorsLayer};
use tracing::info;

use crate::a100::A100Gateway;
use crate::auth::{constant_time_eq, AuthService, Principal};
use crate::config::Config;
use crate::db::Database;
use crate::decision_gate::DecisionGateService;
use crate::deployer::CdDeployerService;
use crate::enterprise::{
    check_repo_permission, EnterpriseService, FeishuConfig, GitLabOAuthConfig, LdapConfig, RepoPerm,
};
use crate::git_provider::{verify_github_signature, MultiGitClient};
use crate::gitlab::GitLabClient;
use crate::graph::CodeGraphService;
use crate::healer::CiHealerService;
use crate::issue_coder::IssueCoderService;
use crate::k8s::K8sClient;
use crate::k8s_job_runner::K8sJobSandboxRunner;
use crate::memory::MemoryService;
use crate::models::{
    ApprovalActionRequest, ConnectRepoRequest, CreateReleaseRequest, DeploymentPatch, LoginRequest,
    MemorySearchRequest, PolicyConfig, RecordIncidentRequest, RepositoryRecord, RollbackRequest,
    TriggerHealRequest, TriggerIssueCodeRequest, TriggerReviewRequest,
};
use crate::reviewer::MrReviewerService;
use crate::sandbox::SandboxManager;
use crate::slo_watchdog::{SloConfig, SloWatchdogService};

struct HealthSample {
    revision: i64,
    at: std::time::Instant,
    value: Value,
}
#[derive(Clone)]
struct AppState {
    health_cache: Arc<tokio::sync::Mutex<Option<HealthSample>>>,
    models: ModelServices,
    catalog: Arc<inference::Catalog>,
    cfg: Config,
    db: Arc<Database>,
    auth: Arc<AuthService>,
    gitlab: Arc<GitLabClient>,
    k8s: Arc<K8sClient>,
    enterprise: Arc<EnterpriseService>,
    git_providers: Arc<MultiGitClient>,
    k8s_jobs: Arc<K8sJobSandboxRunner>,
    proxy_http: reqwest::Client,
}

#[derive(Clone)]
struct ModelServices {
    a100: Arc<A100Gateway>,
    graph: Arc<CodeGraphService>,
    memory: Arc<MemoryService>,
    reviewer: Arc<MrReviewerService>,
    healer: Arc<CiHealerService>,
    issue_coder: Arc<IssueCoderService>,
    deployer: Arc<CdDeployerService>,
    slo: Arc<SloWatchdogService>,
}

impl ModelServices {
    fn new(
        cfg: &Config,
        db: &Arc<Database>,
        a100: Arc<A100Gateway>,
        gitlab: &Arc<GitLabClient>,
        k8s: &Arc<K8sClient>,
        enterprise: &Arc<EnterpriseService>,
    ) -> Self {
        let graph = Arc::new(CodeGraphService::new(a100.clone()));
        let memory = Arc::new(MemoryService::new(
            db.clone(),
            a100.clone(),
            gitlab.clone(),
            graph.clone(),
        ));
        let decision_gate = Arc::new(DecisionGateService::new(db.clone(), a100.clone()));
        let sandbox = Arc::new(SandboxManager::new(
            cfg.workspace_root.clone(),
            &cfg.gitlab_url,
        ));
        let reviewer = Arc::new(MrReviewerService::new(
            db.clone(),
            a100.clone(),
            gitlab.clone(),
            memory.clone(),
            decision_gate.clone(),
            sandbox.clone(),
        ));
        let healer = Arc::new(CiHealerService::new(
            db.clone(),
            a100.clone(),
            gitlab.clone(),
            memory.clone(),
            decision_gate.clone(),
            sandbox.clone(),
        ));
        let issue_coder = Arc::new(IssueCoderService::new(
            db.clone(),
            a100.clone(),
            gitlab.clone(),
            memory.clone(),
            sandbox,
        ));
        let deployer = Arc::new(CdDeployerService::new(
            cfg.clone(),
            db.clone(),
            gitlab.clone(),
            k8s.clone(),
            memory.clone(),
            decision_gate.clone(),
        ));
        let slo = Arc::new(SloWatchdogService::new(
            db.clone(),
            k8s.clone(),
            deployer.clone(),
            enterprise.clone(),
        ));

        Self {
            a100,
            graph,
            memory,
            reviewer,
            healer,
            issue_coder,
            deployer,
            slo,
        }
    }
}

impl AppState {
    async fn active_models(&self) -> anyhow::Result<ModelServices> {
        let mut settings = inference::Stored::read(&self.db).await?;
        settings.overrides.extend(activity::models());
        if settings.overrides.is_empty() {
            return Ok(self.models.clone());
        }
        let gateway = self
            .models
            .a100
            .configured(self.catalog.resolve(&settings.overrides)?);
        Ok(ModelServices::new(
            &self.cfg,
            &self.db,
            Arc::new(gateway),
            &self.gitlab,
            &self.k8s,
            &self.enterprise,
        ))
    }
}

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<Value>)>;

fn err(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({"detail": msg.into()})))
}

fn db_err(e: anyhow::Error) -> (StatusCode, Json<Value>) {
    tracing::error!(error=%e,"database operation failed");
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        language::t("数据库暂时不可用", "Database temporarily unavailable"),
    )
}

async fn require_auth(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Principal, (StatusCode, Json<Value>)> {
    let raw = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .unwrap_or("")
        .trim();
    if token.is_empty() {
        return Err(err(StatusCode::UNAUTHORIZED, "missing bearer token"));
    }
    let (email, jti, _) = state
        .auth
        .token_identity(token)
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "invalid token"))?;
    if state.db.revoked(&jti).await.map_err(db_err)? {
        return Err(err(StatusCode::UNAUTHORIZED, "token revoked"));
    }
    let db_active = state
        .db
        .get_enterprise_user(&email)
        .await
        .map_err(db_err)?
        .map(|u| u.6);
    state
        .auth
        .validate_any(token, db_active)
        .map_err(|e| err(StatusCode::UNAUTHORIZED, e))
}

async fn require_repo_perm(
    state: &AppState,
    user: &Principal,
    gitlab_project_id: i64,
    perm: RepoPerm,
) -> Result<(), (StatusCode, Json<Value>)> {
    check_repo_permission(&state.db, user, gitlab_project_id, perm)
        .await
        .map_err(|e| err(StatusCode::FORBIDDEN, e))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "shipwright_server=info,tower_http=info".into()),
        )
        .init();

    if std::env::args().nth(1).as_deref() == Some("traffic") {
        return traffic::serve().await;
    }
    let cfg = Config::from_env();
    if std::env::args().nth(1).as_deref() == Some("check-sandbox") {
        return K8sJobSandboxRunner::verify_fixture(&cfg).await;
    }
    let db = Arc::new(Database::connect(&std::env::var("DATABASE_URL")?).await?);
    let role = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("SHIPWRIGHT_ROLE").ok())
        .unwrap_or_else(|| "api".into());
    match role.as_str() {
        "migrate" => return db.migrate().await,
        "import-sqlite" | "check-sqlite" => {
            let counts = import::sqlite(&db, &cfg.db_path, role == "check-sqlite").await?;
            println!("{}", counts);
            return Ok(());
        }
        "api" | "worker" | "scheduler" => {
            anyhow::ensure!(db.ready().await, "database not ready, run migrate first")
        }
        _ => anyhow::bail!("unknown Shipwright role"),
    }
    if role == "api" {
        anyhow::ensure!(
            cfg.auth_secret.trim().len() >= 32,
            "Set CICD_AUTH_SECRET to a random secret of at least 32 bytes"
        );
    }
    let auth = Arc::new(AuthService::new(
        cfg.auth_secret.clone(),
        &cfg.auth_users_json,
        cfg.auth_token_ttl_secs,
    ));
    let a100 = Arc::new(A100Gateway::new(cfg.clone()));
    let gitlab = Arc::new(GitLabClient::new(&cfg).with_pool(db.pool.clone()));
    let k8s = Arc::new(K8sClient::new());
    let enterprise = Arc::new(EnterpriseService::new(cfg.clone(), db.clone()));
    let git_providers = Arc::new(MultiGitClient::new());
    let k8s_jobs = Arc::new(K8sJobSandboxRunner::new(
        cfg.clone(),
        db.clone(),
        k8s.clone(),
        gitlab.clone(),
    ));
    let model_services = ModelServices::new(&cfg, &db, a100, &gitlab, &k8s, &enterprise);
    let catalog = Arc::new(inference::Catalog::deployed(&cfg)?);
    let proxy_http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;

    let state = AppState {
        health_cache: Default::default(),
        models: model_services,
        catalog,
        cfg: cfg.clone(),
        db,
        auth,
        gitlab,
        k8s,
        enterprise,
        git_providers,
        k8s_jobs,
        proxy_http,
    };

    if role != "api" {
        info!(role=%role,version=env!("CARGO_PKG_VERSION"),"starting Shipwright");
        return jobs::serve(state, role).await;
    }
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let app = Router::new()
        // Health
        .route("/health", get(health))
        .route("/health/live", get(health))
        .route("/health/ready", get(readiness))
        .route("/api/v3/jobs", get(operations::jobs))
        .route("/api/v3/jobs/:id/events", get(operations::events))
        .route("/api/v3/jobs/:id/action", post(operations::act))
        .route("/api/v3/usage", get(operations::usage))
        .route(
            "/api/v3/options/:pid",
            get(operations::get_options).put(operations::save_options),
        )
        .route("/api/v3/jobs/:id", get(api_job))
        .route("/api/v3/queue", get(api_queue))
        .route("/api/v3/models", get(model_api::get).put(model_api::save))
        .route("/api/v3/models/test", post(model_api::test))
        .route("/api/v3/models/providers/:id", get(model_api::list))
        // Auth
        .route("/auth/login", post(auth_login))
        .route("/auth/logout", post(auth_logout))
        .route("/auth/me", get(auth_me))
        // Real GitLab Webhook
        .route("/webhooks/gitlab", post(gitlab_webhook))
        // Managed k3s Preview / Env Reverse Proxy
        .route("/previews/:ns/:svc", get(proxy_preview_root))
        .route("/previews/:ns/:svc/", get(proxy_preview_root))
        .route("/previews/:ns/:svc/*rest", get(proxy_preview_path))
        // Command Feed & System Health & Interactive Playground
        .route("/api/v2/overview", get(api_overview))
        .route("/api/v2/system/health", get(api_system_health))
        .route("/api/v2/playground/simulate", post(api_playground_simulate))
        // GitLab & Repositories
        .route("/api/v2/gitlab/projects", get(api_gitlab_projects))
        .route("/api/v2/repos", get(api_list_repos))
        .route("/api/v2/repos/connect", post(api_connect_repo))
        .route("/api/v2/repos/:pid/index", post(api_index_repo))
        .route(
            "/api/v2/repos/:pid/config",
            axum::routing::put(api_update_repo_config),
        )
        .route("/api/v2/repos/:pid/mrs", get(api_repo_mrs))
        .route("/api/v2/repos/:pid/pipelines", get(api_repo_pipelines))
        .route(
            "/api/v2/repos/:pid/pipelines/:id/jobs",
            get(api_pipeline_jobs),
        )
        .route("/api/v2/repos/:pid/issues", get(api_repo_issues))
        // MR Reviews (review model + graph + vector search + gate + Closed-Loop Actions)
        .route("/api/v2/reviews", get(api_list_reviews))
        .route("/api/v2/reviews/trigger", post(api_trigger_review))
        .route("/api/v2/reviews/:id", get(api_get_review))
        .route("/api/v2/reviews/:id/republish", post(api_republish))
        .route("/api/v2/reviews/:id/ai-fix", post(api_review_ai_fix))
        .route(
            "/api/v2/reviews/:id/merge-check",
            get(api_review_merge_check),
        )
        .route(
            "/api/v2/reviews/:id/resolve-conflicts",
            post(api_review_resolve_conflicts),
        )
        .route("/api/v2/reviews/:id/merge", post(api_review_merge_mr))
        .route("/api/v2/reviews/:id/close", post(api_review_close_mr))
        // CI Self-Healer (Decision gate + coding model + Sandbox + Fix MR)
        .route("/api/v2/heals", get(api_list_heals))
        .route("/api/v2/heals/trigger", post(api_trigger_heal))
        .route("/api/v2/heals/:id", get(api_get_heal))
        // Repo-bound Issue-to-PR
        .route("/api/v2/issues/code", post(api_issue_to_mr))
        // Real Kubernetes Releases & Previews & Rollbacks
        .route(
            "/api/v2/releases",
            get(api_list_releases).post(api_create_release),
        )
        .route(
            "/api/v2/releases/:id",
            get(api_get_release).delete(api_destroy_preview),
        )
        .route("/api/v2/releases/:id/approve", post(api_approve_release))
        .route("/api/v2/releases/:id/reject", post(api_reject_release))
        .route("/api/v2/releases/:id/rollback", post(api_rollback_release))
        .route("/api/v2/releases/:id/refresh", post(api_refresh_release))
        // Delivery Memory (Qdrant + Jina + Neo4j 5) & Policy
        .route("/api/v2/memory/stats", get(api_memory_stats))
        .route("/api/v2/memory/search", post(api_memory_search))
        .route("/api/v2/memory/incidents", post(api_record_incident))
        .route("/api/v2/graph", get(api_graph_overview))
        .route("/api/v2/policy", get(api_get_policy).put(api_save_policy))
        .route("/api/v2/audit", get(api_list_audit))
        .route("/api/v2/users", get(api_list_users))
        // v3 Enterprise Auth (GitLab OAuth2 + LDAP)
        .route("/auth/providers", get(auth_providers))
        .route("/auth/oauth/gitlab/start", get(auth_gitlab_oauth_start))
        .route(
            "/auth/oauth/gitlab/callback",
            post(auth_gitlab_oauth_callback),
        )
        .route("/auth/ldap/login", post(auth_ldap_login))
        // v3 Multi-Provider Inbound Webhooks
        .route("/webhooks/github", post(github_webhook))
        .route("/api/v3/git-providers/:id/connect", post(connect_github))
        // v3 Enterprise Integrations (GitLab OAuth, LDAP, Feishu)
        .route(
            "/api/v3/integrations/gitlab-oauth",
            get(api_get_gitlab_oauth).put(api_save_gitlab_oauth),
        )
        .route(
            "/api/v3/integrations/ldap",
            get(api_get_ldap).put(api_save_ldap),
        )
        .route("/api/v3/integrations/ldap/test", post(api_test_ldap))
        .route(
            "/api/v3/integrations/feishu",
            get(api_get_feishu).put(api_save_feishu),
        )
        .route("/api/v3/integrations/feishu/test", post(api_test_feishu))
        // v3 Per-Repository RBAC
        .route(
            "/api/v3/rbac/users",
            get(api_v3_list_users).post(api_v3_upsert_user),
        )
        .route(
            "/api/v3/rbac/bindings",
            get(api_v3_list_rbac).put(api_v3_upsert_rbac),
        )
        .route(
            "/api/v3/rbac/bindings/:id",
            axum::routing::delete(api_v3_delete_rbac),
        )
        // v3 Multi-Provider Git (GitLab / GitHub)
        .route(
            "/api/v3/git-providers",
            get(api_v3_list_git_providers).post(api_v3_upsert_git_provider),
        )
        .route(
            "/api/v3/git-providers/:id",
            axum::routing::delete(api_v3_delete_git_provider),
        )
        .route(
            "/api/v3/git-providers/:id/test",
            post(api_v3_test_git_provider),
        )
        .route(
            "/api/v3/git-providers/:id/repos",
            get(api_v3_git_provider_repos),
        )
        // v3 Ephemeral k8s Job Container Sandbox
        .route("/api/v3/sandbox/jobs", get(api_v3_list_sandbox_jobs))
        .route("/api/v3/sandbox/jobs/run", post(api_v3_run_sandbox_job))
        // v3 Native k3s Canary Progressive Rollout
        .route("/api/v3/releases/:id/canary", post(api_v3_start_canary))
        .route(
            "/api/v3/releases/:id/canary/promote",
            post(api_v3_promote_canary),
        )
        .route(
            "/api/v3/releases/:id/canary/abort",
            post(api_v3_abort_canary),
        )
        // v3 Runtime SLO Watchdog & Auto-Rollback
        .route(
            "/api/v3/slo/config",
            get(api_v3_get_slo_config).put(api_v3_save_slo_config),
        )
        .route("/api/v3/slo/snapshots", get(api_v3_list_slo_snapshots))
        .route("/api/v3/slo/evaluate", post(api_v3_evaluate_slo))
        .layer(axum::middleware::from_fn(language::request_locale))
        .layer(cors)
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    info!(bind=%cfg.bind_addr,version=env!("CARGO_PKG_VERSION"),"Shipwright API listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(stop_signal())
        .await?;
    Ok(())
}

// ------------------------------------------------------------------
// Health & Auth Handlers
// ------------------------------------------------------------------

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! { _=term.recv()=>{},_=tokio::signal::ctrl_c()=>{} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
async fn readiness(State(st): State<AppState>) -> ApiResult<Value> {
    if !st.db.ready().await {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "PostgreSQL unavailable",
        ));
    }
    Ok(Json(json!({"status":"ready","version":st.cfg.app_version})))
}
async fn api_job(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let row = st
        .db
        .job_status(&id, &user.email, user.role == "admin")
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "job not found"))?;
    Ok(Json(row))
}
async fn api_queue(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    require_auth(&st, &headers).await?;
    Ok(Json(st.db.queue_stats().await.map_err(db_err)?))
}

async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "app": st.cfg.app_name,
        "version": st.cfg.app_version,
        "runtime": "rust-axum"
    }))
}

async fn auth_login(State(st): State<AppState>, Json(req): Json<LoginRequest>) -> ApiResult<Value> {
    let (token, user) = match st.auth.authenticate(&req.email, &req.password) {
        Ok(pair) => pair,
        Err(first_err) => {
            if let Some((uid, email, name, role, _src, hash, active)) = st
                .db
                .get_enterprise_user(&req.email)
                .await
                .map_err(db_err)?
            {
                if !active {
                    return Err(err(StatusCode::UNAUTHORIZED, "user account is disabled"));
                }
                if !hash.is_empty() && bcrypt::verify(&req.password, &hash).unwrap_or(false) {
                    let principal = Principal {
                        id: uid,
                        email,
                        name,
                        role: role.clone(),
                        tenant_id: "default".to_string(),
                        permissions: if role == "admin" {
                            vec!["*".into()]
                        } else {
                            vec!["read".into(), "write".into()]
                        },
                    };
                    let tok = st
                        .auth
                        .issue_token_for_principal(&principal)
                        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                    (tok, principal)
                } else {
                    return Err(err(StatusCode::UNAUTHORIZED, first_err));
                }
            } else {
                return Err(err(StatusCode::UNAUTHORIZED, first_err));
            }
        }
    };
    st.db
        .add_audit(&user.email, "auth.login", &user.id, json!({}))
        .await;
    Ok(Json(json!({
        "access_token": token,
        "token_type": "bearer",
        "expires_in": st.cfg.auth_token_ttl_secs,
        "user": user
    })))
}

async fn auth_logout(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    if let Some(tok) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    {
        if let Some((_, id, exp)) = st.auth.token_identity(tok.trim()) {
            st.db
                .remember_state("revoked", &id, exp + 60)
                .await
                .map_err(db_err)?;
        }
    }
    Ok(Json(json!({"status": "logged_out"})))
}

async fn auth_me(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    Ok(Json(json!(user)))
}

// ------------------------------------------------------------------
// Live k3s Preview / Environment Reverse Proxy
// ------------------------------------------------------------------

async fn proxy_preview_root(
    State(st): State<AppState>,
    Path((ns, svc)): Path<(String, String)>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> Response {
    proxy_preview_inner(st, ns, svc, &uri).await
}

async fn proxy_preview_path(
    State(st): State<AppState>,
    Path((ns, svc, _)): Path<(String, String, String)>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> Response {
    proxy_preview_inner(st, ns, svc, &uri).await
}

fn preview_path(uri: &axum::http::Uri) -> String {
    let path = uri.path().splitn(5, '/').nth(4).unwrap_or("");
    match uri.query() {
        Some(q) => format!("/{path}?{q}"),
        None => format!("/{path}"),
    }
}
async fn proxy_preview_inner(
    st: AppState,
    ns: String,
    svc: String,
    uri: &axum::http::Uri,
) -> Response {
    let allowed = [
        st.cfg.k8s_preview_namespace.as_str(),
        st.cfg.k8s_staging_namespace.as_str(),
        st.cfg.k8s_prod_namespace.as_str(),
    ];
    if !allowed.contains(&ns.as_str())
        || !svc
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return (
            StatusCode::FORBIDDEN,
            "forbidden preview namespace or service",
        )
            .into_response();
    }
    let upstream = format!("http://{svc}.{ns}.svc.cluster.local{}", preview_path(uri));
    match st.proxy_http.get(&upstream).send().await {
        Ok(resp) => {
            let mut response = Response::builder().status(resp.status());
            for key in [
                "content-type",
                "cache-control",
                "content-language",
                "last-modified",
                "etag",
                "content-encoding",
            ] {
                if let Some(v) = resp.headers().get(key) {
                    response = response.header(key, v);
                }
            }
            let bytes = futures_util::stream::try_unfold(resp, |mut stream| async move {
                stream.chunk().await.map(|c| c.map(|chunk| (chunk, stream)))
            });
            response
                .body(axum::body::Body::from_stream(bytes))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("Preview upstream unavailable: {e}"),
        )
            .into_response(),
    }
}

// ------------------------------------------------------------------
// Real GitLab Webhook Receiver (Event-Driven Delivery Loop!)
// ------------------------------------------------------------------

async fn gitlab_webhook(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> ApiResult<Value> {
    let expected = st.cfg.gitlab_webhook_secret.trim();
    if !expected.is_empty() {
        let provided = headers
            .get("x-gitlab-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
            return Err(err(StatusCode::UNAUTHORIZED, "invalid x-gitlab-token"));
        }
    }

    let event_type = headers
        .get("x-gitlab-event")
        .and_then(|v| v.to_str().ok())
        .or_else(|| payload["object_kind"].as_str())
        .unwrap_or("unknown")
        .to_string();
    let project_id = payload["project"]["id"]
        .as_i64()
        .or_else(|| payload["project_id"].as_i64())
        .unwrap_or(0);

    if project_id <= 0 {
        return Ok(Json(
            json!({"accepted": true, "event": event_type, "action": "ignored_no_project"}),
        ));
    }

    if project_id >= github::FIRST {
        return Err(err(StatusCode::BAD_REQUEST, "invalid GitLab id"));
    }
    queue_hook(
        st,
        headers,
        payload,
        project_id,
        event_type,
        "gitlab-webhook",
    )
    .await
}
async fn queue_hook(
    st: AppState,
    headers: HeaderMap,
    payload: Value,
    project_id: i64,
    event_type: String,
    actor: &str,
) -> ApiResult<Value> {
    let kind = payload["object_kind"].as_str().unwrap_or("");
    let Some(repository) = st
        .db
        .get_repository_by_gitlab_id(project_id)
        .await
        .map_err(db_err)?
    else {
        return Ok(Json(
            json!({"accepted":true,"action":"ignored_unconnected_project"}),
        ));
    };
    let policy = match activity::read(&st.db, project_id)
        .await
        .map_err(db_err)?
        .1
        .policy
    {
        Some(p) => p,
        None => st.db.get_policy().await.map_err(db_err)?,
    };
    let attrs = &payload["object_attributes"];
    let mut commands = Vec::new();
    let pid = project_id;
    let event_id = headers
        .get(if actor == "github-webhook" {
            "x-github-delivery"
        } else {
            "x-gitlab-event-uuid"
        })
        .and_then(|v| v.to_str().ok())
        .or_else(|| attrs["updated_at"].as_str())
        .unwrap_or("");
    match kind {
        "merge_request" => {
            let iid = attrs["iid"].as_i64().unwrap_or_default();
            let action = attrs["action"].as_str().unwrap_or_default();
            let sha = attrs["last_commit"]["id"].as_str().unwrap_or_default();
            if iid > 0 && matches!(action, "open" | "reopen" | "update") && !sha.is_empty() {
                let req = TriggerReviewRequest {
                    gitlab_project_id: pid,
                    mr_iid: iid,
                    post_to_gitlab: true,
                    async_mode: true,
                };
                commands.push((
                    format!("review/{pid}/{iid}/{sha}"),
                    Task::Review {
                        req,
                        sha: Some(sha.into()),
                    },
                ));
                if policy.auto_preview_mr && attrs["fork"] != true {
                    let branch = attrs["source_branch"].as_str().unwrap_or("main");
                    let key = if action == "reopen" {
                        format!("reopen/{event_id}")
                    } else {
                        "open".into()
                    };
                    commands.push((
                        format!("preview/{pid}/{iid}/{sha}/{key}"),
                        jobs::preview(pid, iid, branch, sha),
                    ));
                }
            } else if iid > 0 && matches!(action, "merge" | "close") {
                commands.push((
                    format!("cleanup/{pid}/{iid}/{sha}/{event_id}"),
                    Task::Cleanup { pid, iid },
                ));
            }
        }
        "pipeline" => {
            let pipeline = attrs["id"].as_i64().unwrap_or_default();
            let sha = attrs["sha"].as_str().unwrap_or_default();
            if pipeline > 0 && attrs["source"] != "external" {
                if attrs["status"] == "failed"
                    && (policy.auto_heal_regression || policy.auto_retry_flake)
                {
                    let mut failed: Vec<Option<i64>> = payload["builds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|b| b["status"] == "failed" && b["allow_failure"] != true)
                        .filter_map(|b| b["id"].as_i64().map(Some))
                        .collect();
                    if failed.is_empty() {
                        failed.push(None)
                    }
                    for job_id in failed {
                        let req = TriggerHealRequest {
                            gitlab_project_id: pid,
                            pipeline_id: pipeline,
                            job_id,
                            mr_iid: payload["merge_request"]["iid"].as_i64(),
                            async_mode: true,
                        };
                        commands.push((
                            // A rerun has the same Actions run ID. Do not recursively heal failed retries.
                            format!("heal/{pid}/{pipeline}/{sha}/{}", job_id.unwrap_or_default()),
                            Task::Heal { req },
                        ));
                    }
                } else if attrs["status"] == "success" && !sha.is_empty() && policy.auto_preview_mr
                {
                    commands.push((
                        format!("ci_preview/{pid}/{pipeline}/{sha}"),
                        Task::Pipeline {
                            pid,
                            pipeline,
                            sha: sha.into(),
                        },
                    ));
                }
            }
        }
        "push" => {
            let branch = payload["project"]["default_branch"]
                .as_str()
                .unwrap_or(&repository.default_branch);
            if let Some(sha) = payload["after"].as_str().filter(|s| {
                !s.is_empty()
                    && !s.chars().all(|c| c == '0')
                    && (actor == "github-webhook"
                        || payload["ref"] == format!("refs/heads/{branch}"))
            }) {
                commands.push((
                    format!("index/{pid}/{sha}/{event_id}"),
                    Task::Index { pid, force: false },
                ));
            }
        }
        _ => {}
    }
    let mut ids = Vec::new();
    // GitLab headers have no relationship to an operator's portal language.
    let locale = inference::Stored::read(&st.db)
        .await
        .map_err(db_err)?
        .for_repo(pid);
    for (key, task) in commands {
        ids.push(
            language::scope(locale, task.submit(&st.db, actor, Some(&key)))
                .await
                .map_err(db_err)?,
        );
    }
    st.db
        .add_audit(
            actor,
            &format!("webhook.{kind}"),
            &format!("project:{pid}"),
            json!({"jobs":ids}),
        )
        .await;
    Ok(Json(
        json!({"accepted":true,"event":event_type,"project_id":pid,"job_ids":ids}),
    ))
}

// ------------------------------------------------------------------
// Command Feed & System Health
// ------------------------------------------------------------------

async fn api_overview(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let repos = st.db.list_repositories().await.map_err(db_err)?;
    let reviews = st.db.review_summaries(None, 25).await.map_err(db_err)?;
    let heals = st.db.heal_summaries(None, 25).await.map_err(db_err)?;
    let audits = st.db.list_audit_logs(20).await.map_err(db_err)?;
    let cards = st
        .db
        .release_cards(None, None, false)
        .await
        .map_err(db_err)?;
    let pending_approvals: Vec<_> = cards
        .iter()
        .filter(|r| r["status"] == "waiting_approval")
        .collect();
    let live_envs: Vec<_> = cards
        .iter()
        .filter(|r| matches!(r["status"].as_str(), Some("healthy" | "live" | "degraded")))
        .collect();
    let counts = st.db.dashboard_counts().await.map_err(db_err)?;
    let admin = user.role == "admin" || user.permissions.iter().any(|p| p == "*");
    let mut queue = st
        .db
        .queue_for((!admin).then_some(user.email.as_str()))
        .await
        .map_err(db_err)?;
    queue["scope"] = json!(if admin { "system" } else { "mine" });
    // Deduplicate recent MR reviews by (gitlab_project_id, mr_iid) so each MR shows only its latest review on Command Feed
    let mut seen_mrs = std::collections::HashSet::new();
    let mut unique_reviews = Vec::new();
    for r in &reviews {
        if seen_mrs.insert((r["gitlab_project_id"].as_i64(), r["mr_iid"].as_i64())) {
            unique_reviews.push(r.clone());
        }
    }
    let mut seen_pipes = std::collections::HashSet::new();
    let mut unique_heals = Vec::new();
    for h in &heals {
        if seen_pipes.insert((h["gitlab_project_id"].as_i64(), h["pipeline_id"].as_i64())) {
            unique_heals.push(h.clone());
        }
    }
    Ok(Json(json!({
        "queue":queue,
        "kpi": {
            "connected_repos": repos.len(),
            "mr_reviews": counts["reviews"],
            "ci_heals": counts["heals"],
            "verified_heals": counts["verified"],
            "retry_requests":counts["retried"],
            "pending_approvals": pending_approvals.len(),
            "live_environments": live_envs.len(),
            "memory_lessons": counts["memory"],
        },
        "pending_approvals": pending_approvals,
        "recent_reviews": unique_reviews.into_iter().take(8).collect::<Vec<_>>(),
        "recent_heals": unique_heals.into_iter().take(8).collect::<Vec<_>>(),
        "live_releases": live_envs.into_iter().take(10).collect::<Vec<_>>(),
        "recent_audits": audits,
        "repos": repos,
    })))
}

#[derive(serde::Deserialize)]
struct SimulateRequest {
    gitlab_project_id: i64,
    scenario: String,
}

async fn api_playground_simulate(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SimulateRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, req.gitlab_project_id, RepoPerm::Review).await?;
    let models = st.active_models().await.map_err(db_err)?;
    let proj = st
        .gitlab
        .get_project(req.gitlab_project_id)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let def_branch = proj["default_branch"]
        .as_str()
        .unwrap_or("main")
        .to_string();

    match req.scenario.as_str() {
        "bug_mr" => {
            let ts = chrono::Utc::now().timestamp() % 100000;
            let tree = st
                .gitlab
                .list_tree(req.gitlab_project_id, &def_branch)
                .await
                .unwrap_or_default();
            let has_pricing = tree
                .iter()
                .any(|it| it["path"].as_str() == Some("pricing.py"));
            let (branch, commit_msg, actions, mr_title, mr_desc) = if has_pricing {
                let buggy_code = "def calculate_total(subtotal: float, discount_pct: float = 0.0, tax_rate: float = 0.08) -> float:\n    if subtotal < 0:\n        raise ValueError(\"subtotal must be non-negative\")\n    if not (0.0 <= discount_pct <= 100.0):\n        raise ValueError(\"discount_pct must be between 0 and 100\")\n    discounted = subtotal * (1.0 - discount_pct / 100.0)\n    # Intentional verification regression: subtracts tax instead of adding tax\n    return round(discounted * (1.0 - tax_rate), 2)\n";
                (
                    format!("verify/regression-{ts}"),
                    language::t("refactor: 调整税费计算（验证流程）", "refactor: adjust tax calculation (verification probe)").to_string(),
                    vec![json!({"action": "update", "file_path": "pricing.py", "content": buggy_code})],
                    localized!("refactor: 调整税费计算（#{ts}）", "refactor: adjust tax calculation (#{ts})"),
                    language::t("由 Shipwright 创建的验证 MR，用于检查代码审查、CI 自动修复和预览环境。", "Verification MR created from Shipwright Playbook to test MR review, CI failure self-healing, and live k3s Preview.").to_string(),
                )
            } else {
                let probe_path = format!("tests/test_shipwright_probe_{ts}.py");
                let probe_code = "def compute_checksum(items):\n    # Intentional bug for CI self-heal verification: returns negative sum\n    return -sum(items)\n\ndef test_compute_checksum():\n    assert compute_checksum([10, 20, 30]) == 60\n".to_owned();
                (
                    format!("verify/ci-probe-{ts}"),
                    localized!("test: 添加 CI 验证测试 #{ts}", "test: add CI verification probe #{ts}"),
                    vec![json!({"action": "create", "file_path": probe_path, "content": probe_code})],
                    localized!("test: 验证 CI 与代码审查（#{ts}）", "test: CI & review verification probe (#{ts})"),
                    language::t("由 Shipwright 创建的验证 MR，用于检查代码审查、索引和 CI 自动修复。", "Repo-agnostic verification MR created by Shipwright to exercise MR review, Neo4j indexing, and Coding Agent CI self-healing.").to_string(),
                )
            };
            let base = st
                .gitlab
                .get_commit(req.gitlab_project_id, &def_branch)
                .await
                .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
            let sha = base["id"]
                .as_str()
                .ok_or_else(|| err(StatusCode::CONFLICT, "missing SHA"))?;
            st.gitlab
                .commit_files(req.gitlab_project_id, &branch, sha, &commit_msg, actions)
                .await
                .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
            let mr = st
                .gitlab
                .create_merge_request(
                    req.gitlab_project_id,
                    &branch,
                    &def_branch,
                    &mr_title,
                    &mr_desc,
                )
                .await
                .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
            let mr_iid = mr["iid"].as_i64().unwrap_or(0);
            let job = Task::Review {
                req: TriggerReviewRequest {
                    gitlab_project_id: req.gitlab_project_id,
                    mr_iid,
                    post_to_gitlab: true,
                    async_mode: true,
                },
                sha: None,
            }
            .submit(&st.db, &user.email, None)
            .await
            .map_err(db_err)?;
            Ok(Json(json!({
                "scenario": "bug_mr",
                "mr_iid": mr_iid,
                "mr_url": mr["web_url"],
                "branch": branch,
                "job_id": job,
                "message": localized!("已创建真实 MR !{mr_iid}，审查任务已入队。","Created MR !{mr_iid} and queued the review.")
            })))
        }
        "risky_release" => {
            let simulated = models
                .deployer
                .evaluate_release(
                    req.gitlab_project_id,
                    "production",
                    &def_branch,
                    None,
                    None,
                    &user.email,
                    false,
                )
                .await
                .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
            Ok(Json(
                json!({"scenario":"risky_release","simulated":true,"decision":simulated.decision,
                "message":localized!("审批演练结果为 {}，生产环境未变更。","Approval preview returned {}. Production was unchanged.",simulated.decision["verdict"].as_str().unwrap_or("unknown"))}),
            ))
        }
        _ => Err(err(
            StatusCode::BAD_REQUEST,
            "unknown scenario (use bug_mr or risky_release)",
        )),
    }
}

async fn api_system_health(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let revision = inference::Stored::read(&st.db)
        .await
        .map_err(db_err)?
        .revision;
    let mut cache = st.health_cache.lock().await;
    if let Some(hit) = cache
        .as_ref()
        .filter(|s| s.revision == revision && s.at.elapsed().as_secs() < 60)
    {
        let mut result = hit.value.clone();
        result["age_seconds"] = json!(hit.at.elapsed().as_secs());
        return Ok(Json(result));
    }
    let mut context = activity::Activity::new(&st.db, &st.catalog, 0, None, 0)
        .await
        .map_err(db_err)?;
    context.purpose = "health";
    activity::CURRENT.scope(context,async {
    let models = st.active_models().await.map_err(db_err)?;
    let (a100_h, gitlab_h, k8s_h) = tokio::join!(
        models.a100.health_summary(),
        st.gitlab.health(),
        st.k8s.health()
    );
    let result=json!({
        "age_seconds":0,
        "control_plane": {"ok": true, "version": st.cfg.app_version, "runtime": "rust-axum"},
        "gitlab": gitlab_h,
        "k8s": k8s_h,
        "a100": a100_h
    });
    *cache=Some(HealthSample{revision,at:std::time::Instant::now(),value:result.clone()});
    Ok(Json(result))
    }).await
}

// ------------------------------------------------------------------
// GitLab & Repositories
// ------------------------------------------------------------------

async fn api_gitlab_projects(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .gitlab
        .list_projects()
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

async fn api_list_repos(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .db
        .list_repositories()
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

async fn api_connect_repo(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ConnectRepoRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    if req.gitlab_project_id >= github::FIRST {
        require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    }
    let deployment = validate_deployment(req.deployment)?;
    let proj = st
        .gitlab
        .get_project(req.gitlab_project_id)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;

    let mut webhook_id = None;
    if req.register_webhook {
        let hook = st
            .gitlab
            .ensure_webhook(
                req.gitlab_project_id,
                if req.gitlab_project_id >= github::FIRST {
                    &st.cfg.public_base_url
                } else {
                    &st.cfg.webhook_callback_url
                },
                &st.cfg.gitlab_webhook_secret,
            )
            .await;
        match hook {
            Ok(v) => webhook_id = v["id"].as_i64(),
            Err(e) if req.gitlab_project_id >= github::FIRST => {
                return Err(err(StatusCode::BAD_GATEWAY, e.to_string()))
            }
            _ => {}
        }
    }
    let rec = st
        .db
        .upsert_repository(
            RepositoryRecord {
                id: String::new(),
                gitlab_project_id: req.gitlab_project_id,
                path_with_namespace: proj["path_with_namespace"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                name: proj["name"].as_str().unwrap_or("").to_string(),
                default_branch: proj["default_branch"]
                    .as_str()
                    .unwrap_or("main")
                    .to_string(),
                web_url: proj["web_url"].as_str().unwrap_or("").to_string(),
                http_url: proj["http_url_to_repo"].as_str().unwrap_or("").to_string(),
                webhook_id,
                indexed_commit_sha: None,
                indexed_chunks: 0,
                indexed_nodes: 0,
                indexed_edges: 0,
                indexed_at: None,
                deploy_image: None,
                deploy_port: 8000,
                health_path: "/health".into(),
                created_at: String::new(),
                updated_at: String::new(),
            },
            deployment,
        )
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut index_result = Value::Null;
    if req.index_now {
        let id = Task::Index {
            pid: req.gitlab_project_id,
            force: false,
        }
        .submit(&st.db, &user.email, None)
        .await
        .map_err(db_err)?;
        index_result = json!({"queued":true,"job_id":id});
    }
    let updated = st
        .db
        .get_repository_by_gitlab_id(req.gitlab_project_id)
        .await
        .ok()
        .flatten()
        .unwrap_or(rec);
    st.db
        .add_audit(
            &user.email,
            "repo.connected",
            &updated.path_with_namespace,
            json!({"webhook_id": webhook_id}),
        )
        .await;
    Ok(Json(
        json!({"repository": updated, "index": index_result, "webhook_registered": req.register_webhook.then_some(webhook_id.is_some())}),
    ))
}

fn validate_deployment(
    mut req: DeploymentPatch,
) -> Result<DeploymentPatch, (StatusCode, Json<Value>)> {
    if req.deploy_port.is_some_and(|p| !(1..=65535).contains(&p)) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid deployment port"));
    }
    req.health_path = req.health_path.map(|value| {
        let path = value.trim();
        if path.is_empty() {
            "/health".to_string()
        } else {
            format!("/{}", path.trim_start_matches('/'))
        }
    });
    Ok(req)
}

async fn api_update_repo_config(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(pid): Path<i64>,
    Json(req): Json<DeploymentPatch>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, pid, RepoPerm::DeployStaging).await?;
    let req = validate_deployment(req)?;
    let saved = st
        .db
        .update_deploy_config(
            pid,
            req.deploy_image,
            req.deploy_port,
            req.health_path.as_deref(),
        )
        .await
        .map_err(db_err)?;
    st.db.add_audit(
        &user.email,
        "repo.config_updated",
        &saved.path_with_namespace,
        json!({"deploy_image": saved.deploy_image, "deploy_port": saved.deploy_port, "health_path": saved.health_path}),
    ).await;
    Ok(Json(json!({"repository": saved})))
}

async fn api_index_repo(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    Path(pid): Path<i64>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, pid, RepoPerm::Review).await?;
    dispatch(
        &st,
        &user.email,
        Task::Index {
            pid,
            force: q.get("force").is_some_and(|v| v == "true"),
        },
        false,
    )
    .await
}

async fn api_repo_mrs(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(pid): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let page = q
        .get("page")
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let state = if q.get("state").is_some_and(|q| q == "opened") {
        "opened"
    } else {
        "all"
    };
    let items = st
        .gitlab
        .mr_page(pid, state, page)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let size = if pid >= github::FIRST { 100 } else { 30 };
    Ok(Json(
        json!({"items":items,"page":page,"has_more":items.len()==size}),
    ))
}

async fn api_repo_pipelines(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(pid): Path<i64>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let raw_items = st
        .gitlab
        .list_pipelines(pid)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let mut items = Vec::new();
    for mut p in raw_items {
        let p_ref = p["ref"].as_str().unwrap_or("");
        let source = p["source"].as_str().unwrap_or("");
        // Hide pure external-status pipelines (e.g. refs/merge-requests/*/head created solely by commit statuses)
        if source == "external" || p_ref.starts_with("refs/merge-requests/") {
            continue;
        }
        // Resolving jobs may take two or more provider calls per run.
        p["healable"] = Value::Null;
        items.push(p);
    }
    Ok(Json(json!({"items":items})))
}
async fn api_pipeline_jobs(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path((pid, id)): Path<(i64, i64)>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let jobs = tokio::time::timeout(
        std::time::Duration::from_secs(25),
        st.gitlab.list_pipeline_jobs(pid, id),
    )
    .await
    .map_err(|_| err(StatusCode::GATEWAY_TIMEOUT, "Upstream jobs timeout"))?
    .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let failed_jobs = jobs
        .iter()
        .filter(|j| j["status"] == "failed")
        .map(|j| json!({"id":j["id"],"name":j["name"]}))
        .collect::<Vec<_>>();
    Ok(Json(
        json!({"healable":!failed_jobs.is_empty(),"failed_jobs":failed_jobs,"total":jobs.len()}),
    ))
}

async fn api_repo_issues(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(pid): Path<i64>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .gitlab
        .list_issues(pid)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

// ------------------------------------------------------------------
// MR Reviews, CI Heals, Issue-to-PR
// ------------------------------------------------------------------

async fn api_list_reviews(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let pid = q
        .get("gitlab_project_id")
        .and_then(|v| v.parse::<i64>().ok());
    let items = st
        .db
        .review_summaries(pid, 50)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

async fn api_get_review(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let item = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    let mut data = json!(item);
    data["is_latest"] = json!(st.db.is_latest_review(&item).await.map_err(db_err)?);
    Ok(Json(data))
}

async fn api_republish(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let review = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review unavailable"))?;
    require_repo_perm(&st, &user, review.gitlab_project_id, RepoPerm::Review).await?;
    dispatch(&st, &user.email, Task::Publish { id }, false).await
}

async fn api_review_ai_fix(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let r = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    require_repo_perm(&st, &user, r.gitlab_project_id, RepoPerm::Review).await?;
    if !st.db.is_latest_review(&r).await.map_err(db_err)?
        || r.status != "completed"
        || r.findings.as_array().is_none_or(Vec::is_empty)
    {
        return Err(err(
            StatusCode::CONFLICT,
            language::t(
                "请使用最新且有明确发现的已完成审查。",
                "Use the latest completed review with findings.",
            ),
        ));
    }
    dispatch(&st, &user.email, Task::Fix { id, resolve: false }, true).await
}

async fn api_review_merge_check(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let r = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    require_repo_perm(&st, &user, r.gitlab_project_id, RepoPerm::Review).await?;
    dispatch(&st, &user.email, Task::Diagnose { id }, false).await
}

async fn api_review_resolve_conflicts(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let r = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    require_repo_perm(&st, &user, r.gitlab_project_id, RepoPerm::Review).await?;
    dispatch(&st, &user.email, Task::Fix { id, resolve: true }, true).await
}

async fn api_review_merge_mr(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ApprovalActionRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let mut rev = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    require_repo_perm(&st, &user, rev.gitlab_project_id, RepoPerm::Merge).await?;

    if rev.status != "completed"
        || rev.commit_sha.is_empty()
        || rev.verdict == "blocked"
        || !st.db.is_latest_review(&rev).await.map_err(db_err)?
    {
        return Err(err(
            StatusCode::CONFLICT,
            language::t(
                "审查未通过，请重新审查",
                "Review incomplete. Please run the review again.",
            ),
        ));
    }
    let mut already_merged = false;
    // Pre-check GitLab mergeability (retry briefly while GitLab recalculates merge status)
    for _ in 0..4 {
        let mr_info = st
            .gitlab
            .get_merge_request(rev.gitlab_project_id, rev.mr_iid)
            .await
            .map_err(|_| {
                err(
                    StatusCode::BAD_GATEWAY,
                    language::t(
                        "无法核对最新 MR，未执行合并。",
                        "Unable to verify the MR. No merge attempted.",
                    ),
                )
            })?;
        {
            if mr_info["sha"] != rev.commit_sha {
                return Err(err(
                    StatusCode::CONFLICT,
                    language::t(
                        "MR 已更新，请重新审查",
                        "The MR changed. Run another review.",
                    ),
                ));
            }
            let state = mr_info["state"].as_str().unwrap_or("");
            if state == "merged" {
                already_merged = true;
                break;
            }
            if state != "opened" {
                return Err(err(
                    StatusCode::CONFLICT,
                    language::t("MR 不在打开状态。", "MR is not open."),
                ));
            }
            if mr_info["has_conflicts"].as_bool().unwrap_or(false)
                || mr_info["detailed_merge_status"].as_str() == Some("conflict")
            {
                let detail = language::t(
                    "检测到分支冲突，请先进行冲突诊断",
                    "Branch conflicts detected. Inspect the conflicts before merging.",
                );
                return Err(err(StatusCode::CONFLICT, detail));
            }
            if matches!(
                mr_info["detailed_merge_status"].as_str(),
                Some("checking") | Some("unchecked")
            ) {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                continue;
            }
        }
        break;
    }

    let merged = if already_merged {
        json!({"state":"merged"})
    } else {
        st.gitlab
            .merge_merge_request(
                rev.gitlab_project_id,
                rev.mr_iid,
                &rev.commit_sha,
                if req.comment.trim().is_empty() {
                    None
                } else {
                    Some(req.comment.as_str())
                },
            )
            .await
            .map_err(|e| {
                err(
                    StatusCode::CONFLICT,
                    localized!(
                        "代码平台合并失败。{e}",
                        "The provider could not merge this change. {e}"
                    ),
                )
            })?
    };

    // Never turn a confirmed provider merge into an apparent failed merge.
    rev.verdict = "merged".into();
    rev.status = "completed".into();
    let lang = if language::english() { "en" } else { "zh" };
    let receipt=sqlx::query("WITH confirmed AS (
        UPDATE mr_reviews SET verdict='merged',status='completed',updated_at=$2 WHERE id=$1 RETURNING id,gitlab_project_id,mr_iid)
        INSERT INTO merge_followups(review_id,pid,iid,actor,language) SELECT id,gitlab_project_id,mr_iid,$3,$4 FROM confirmed
        ON CONFLICT (review_id) DO NOTHING")
        .bind(&rev.id).bind(crate::models::now_iso()).bind(&user.email).bind(lang).execute(&st.db.pool).await;
    let (cleanup_job, followup) = match receipt {
        Ok(_) => match jobs::dispatch_merged(&st.db, &rev.id).await {
            Ok(id) => (id, "queued"),
            Err(e) => {
                tracing::warn!(error=%e,"merge confirmed, dispatch deferred");
                (None, "pending")
            }
        },
        Err(e) => {
            tracing::error!(error=%e,review=%rev.id,"merge confirmed but database not updated");
            (None, "needs_reconciliation")
        }
    };
    st.db.add_audit(&user.email,"mr.merged",&format!("{}!{}",rev.project_path,rev.mr_iid),
        json!({"review_id":id,"cleanup_job":cleanup_job,"comment":req.comment,"followup":followup})).await;
    Ok(Json(
        json!({"review":rev,"mr_state":"merged","followup":followup,"mr_url":merged["web_url"].as_str().unwrap_or(&rev.web_url),"cleanup_job":cleanup_job}),
    ))
}

async fn api_review_close_mr(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ApprovalActionRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let mut rev = st
        .db
        .get_mr_review(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "review not found"))?;
    require_repo_perm(&st, &user, rev.gitlab_project_id, RepoPerm::Merge).await?;

    if !st.db.is_latest_review(&rev).await.map_err(db_err)? {
        return Err(err(
            StatusCode::CONFLICT,
            language::t("请先查看最新审查。", "Open the latest review first."),
        ));
    }
    if !req.comment.trim().is_empty() {
        let _ = st
            .gitlab
            .comment_merge_request(
                rev.gitlab_project_id,
                rev.mr_iid,
                &localized!(
                    "### Shipwright 人工打回关闭\n- **操作人** {}\n- **说明** {}",
                    "### Shipwright closed this MR after review\n- **Reviewer** {}\n- **Reason** {}",
                    user.email,
                    req.comment.trim()
                ),
            )
            .await;
    }

    let closed = st
        .gitlab
        .close_merge_request(rev.gitlab_project_id, rev.mr_iid)
        .await
        .map_err(|e| {
            err(
                StatusCode::BAD_GATEWAY,
                localized!("关闭 MR / PR 失败。{e}", "Could not close the MR / PR. {e}"),
            )
        })?;

    let cleanup_job = Task::Cleanup {
        pid: rev.gitlab_project_id,
        iid: rev.mr_iid,
    }
    .submit(&st.db, &user.email, None)
    .await
    .map_err(db_err)?;

    rev.verdict = "closed".to_string();
    rev.status = "completed".to_string();
    let saved = st
        .db
        .save_mr_review(&rev)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    st.db
        .add_audit(
            &user.email,
            "mr.closed",
            &format!("{}!{}", rev.project_path, rev.mr_iid),
            json!({"review_id": id, "cleanup_job":cleanup_job, "comment": req.comment}),
        )
        .await;

    Ok(Json(json!({
        "review": saved,
        "mr_state": closed["state"],
        "mr_url": closed["web_url"],
        "cleanup_job":cleanup_job
    })))
}

async fn api_trigger_review(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TriggerReviewRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, req.gitlab_project_id, RepoPerm::Review).await?;
    let background = req.async_mode;
    dispatch(
        &st,
        &user.email,
        Task::Review { req, sha: None },
        background,
    )
    .await
}

async fn api_list_heals(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let pid = q
        .get("gitlab_project_id")
        .and_then(|v| v.parse::<i64>().ok());
    let items = st
        .db
        .heal_summaries(pid, 50)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

async fn api_get_heal(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let item = st
        .db
        .get_ci_heal(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "heal record not found"))?;
    Ok(Json(json!(item)))
}

async fn api_trigger_heal(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TriggerHealRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, req.gitlab_project_id, RepoPerm::Review).await?;
    let background = req.async_mode;
    dispatch(&st, &user.email, Task::Heal { req }, background).await
}

async fn api_issue_to_mr(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TriggerIssueCodeRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, req.gitlab_project_id, RepoPerm::Review).await?;
    let background = false;
    dispatch(&st, &user.email, Task::Issue { req }, background).await
}

// ------------------------------------------------------------------
// Real Kubernetes Releases, Approvals, Rollbacks
// ------------------------------------------------------------------

async fn api_list_releases(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let pid = q
        .get("gitlab_project_id")
        .and_then(|v| v.parse::<i64>().ok());
    let env = q.get("environment").map(|s| s.as_str());
    if let Some(view) = q.get("view").map(String::as_str) {
        if view == "history" {
            return Ok(Json(
                json!({"history":st.db.release_cards(pid,env,true).await.map_err(db_err)?}),
            ));
        }
        if view == "summary" {
            let mut active = vec![];
            let mut pending = vec![];
            let mut transitions = vec![];
            for r in st.db.release_cards(pid, env, false).await.map_err(db_err)? {
                match r["status"].as_str() {
                    Some("waiting_approval") => pending.push(r),
                    Some("deploying" | "needs_reconciliation") => transitions.push(r),
                    _ => active.push(r),
                }
            }
            return Ok(Json(
                json!({"active":active,"pending":pending,"transitions":transitions}),
            ));
        }
    }
    let items = st
        .db
        .list_releases(pid, env, 80)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let active = st
        .db
        .current_releases(pid, env, false)
        .await
        .map_err(db_err)?;
    let pending: Vec<_> = st
        .db
        .current_releases(pid, env, true)
        .await
        .map_err(db_err)?
        .into_iter()
        .filter(|r| r.status == "waiting_approval")
        .collect();
    let history: Vec<_> = items
        .iter()
        .filter(|r| {
            !matches!(
                r.status.as_str(),
                "healthy" | "live" | "degraded" | "waiting_approval"
            )
        })
        .collect();
    Ok(Json(json!({
        "active": active,
        "pending": pending,
        "history": history,
        "items": items
    })))
}

async fn api_get_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let item = st
        .db
        .get_release(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    Ok(Json(json!(item)))
}

async fn api_create_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateReleaseRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    if !matches!(
        req.environment.as_str(),
        "preview" | "staging" | "production"
    ) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid environment"));
    }
    let perm = if req.environment == "production" {
        RepoPerm::DeployProd
    } else {
        RepoPerm::DeployStaging
    };
    require_repo_perm(&st, &user, req.gitlab_project_id, perm).await?;
    dispatch(&st, &user.email, Task::Release { req }, false).await
}

async fn api_approve_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ApprovalActionRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(
        &st,
        &user,
        rel.gitlab_project_id,
        if rel.environment == "production" {
            RepoPerm::DeployProd
        } else {
            RepoPerm::DeployStaging
        },
    )
    .await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Approve(req.comment),
        },
        false,
    )
    .await
}

async fn api_reject_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ApprovalActionRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(
        &st,
        &user,
        rel.gitlab_project_id,
        if rel.environment == "production" {
            RepoPerm::DeployProd
        } else {
            RepoPerm::DeployStaging
        },
    )
    .await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Reject(req.comment),
        },
        false,
    )
    .await
}

async fn api_rollback_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<RollbackRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(&st, &user, rel.gitlab_project_id, RepoPerm::Rollback).await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Rollback(req),
        },
        false,
    )
    .await
}

async fn api_refresh_release(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(&st, &user, rel.gitlab_project_id, RepoPerm::Review).await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Refresh,
        },
        false,
    )
    .await
}

async fn api_destroy_preview(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(
        &st,
        &user,
        rel.gitlab_project_id,
        if rel.environment == "production" {
            RepoPerm::DeployProd
        } else {
            RepoPerm::DeployStaging
        },
    )
    .await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Destroy,
        },
        false,
    )
    .await
}

// ------------------------------------------------------------------
// Delivery Memory, Neo4j Graph, Policy & Audit
// ------------------------------------------------------------------

async fn api_memory_stats(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let models = st.active_models().await.map_err(db_err)?;
    Ok(Json(models.memory.stats().await))
}

async fn api_memory_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<MemorySearchRequest>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let context = activity::Activity::new(
        &st.db,
        &st.catalog,
        req.gitlab_project_id.unwrap_or_default(),
        None,
        0,
    )
    .await
    .map_err(db_err)?;
    activity::CURRENT
        .scope(context, async {
            let models = st.active_models().await.map_err(db_err)?;
            let cols = match req.collection.as_str() {
                "code" => vec![("code", models.memory.col_code())],
                "failures" => vec![("failures", models.memory.col_failures())],
                "incidents" => vec![("incidents", models.memory.col_incidents())],
                _ => vec![
                    ("code", models.memory.col_code()),
                    ("failures", models.memory.col_failures()),
                    ("incidents", models.memory.col_incidents()),
                ],
            };
            let top_k = req.top_k.clamp(1, 50);
            let (hits, reranked) = models
                .memory
                .search_collections(
                    &req.query,
                    &cols,
                    req.gitlab_project_id,
                    top_k.max(10),
                    top_k,
                    req.use_rerank,
                )
                .await
                .map_err(|_| {
                    err(
                        StatusCode::BAD_GATEWAY,
                        language::t(
                            "检索服务暂时不可用，请检查向量模型和索引服务。",
                            "Search is unavailable. Check the embedding and index services.",
                        ),
                    )
                })?;
            Ok(Json(
                json!({"query":req.query,"reranked":reranked,"hits":hits}),
            ))
        })
        .await
}

async fn api_record_incident(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RecordIncidentRequest>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let context = activity::Activity::new(&st.db, &st.catalog, req.gitlab_project_id, None, 0)
        .await
        .map_err(db_err)?;
    activity::CURRENT
        .scope(context, async {
            let models = st.active_models().await.map_err(db_err)?;
            let repo = st
                .db
                .get_repository_by_gitlab_id(req.gitlab_project_id)
                .await
                .ok()
                .flatten();
            let project_path = repo
                .map(|r| r.path_with_namespace)
                .unwrap_or_else(|| format!("project-{}", req.gitlab_project_id));
            let rec = models
                .memory
                .record_incident(
                    req.gitlab_project_id,
                    &project_path,
                    &req.title,
                    &req.summary,
                    &req.root_cause,
                    &req.resolution,
                    &req.files,
                )
                .await
                .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            st.db
                .add_audit(
                    &user.email,
                    "incident.recorded",
                    &rec.id,
                    json!({"title": req.title}),
                )
                .await;
            Ok(Json(json!(rec)))
        })
        .await
}

async fn api_graph_overview(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let pid = q
        .get("gitlab_project_id")
        .and_then(|v| v.parse::<i64>().ok());
    Ok(Json(st.models.graph.overview(pid).await))
}

async fn api_get_policy(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let policy = st.db.get_policy().await.map_err(db_err)?;
    Ok(Json(json!(policy)))
}

async fn api_save_policy(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PolicyConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let saved = st
        .db
        .save_policy(&req)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(&user.email, "policy.updated", "default", json!(saved))
        .await;
    Ok(Json(json!(saved)))
}

async fn api_list_audit(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st.db.list_audit_logs(100).await.map_err(db_err)?;
    Ok(Json(json!({"items": items})))
}

async fn api_list_users(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    Ok(Json(json!({"items": st.auth.public_users()})))
}

// ------------------------------------------------------------------
// v3 Enterprise Auth (GitLab OAuth2 + LDAP), RBAC, Feishu, Multi-Git, k8s Jobs, Canary, SLO
// ------------------------------------------------------------------

async fn auth_providers(State(st): State<AppState>) -> Json<Value> {
    let gl = st.enterprise.get_gitlab_oauth_config().await;
    let ldap = st.enterprise.get_ldap_config().await;
    Json(json!({
        "local": true,
        "gitlab_oauth": {
            "enabled": gl.enabled && !gl.client_id.is_empty(),
            "gitlab_public_url": st.cfg.gitlab_public_url,
            "redirect_uri": gl.redirect_uri,
        },
        "ldap": {
            "enabled": ldap.enabled && !ldap.host.is_empty(),
            "host": ldap.host,
        }
    }))
}

async fn auth_gitlab_oauth_start(
    State(st): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Value> {
    let res = st
        .enterprise
        .start_gitlab_oauth(q.get("redirect_uri").map(|s| s.as_str()))
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(res))
}

#[derive(serde::Deserialize)]
struct OAuthCallbackReq {
    code: String,
    state: String,
    #[serde(default)]
    redirect_uri: Option<String>,
}

async fn auth_gitlab_oauth_callback(
    State(st): State<AppState>,
    Json(req): Json<OAuthCallbackReq>,
) -> ApiResult<Value> {
    let user = st
        .enterprise
        .complete_gitlab_oauth(&req.code, &req.state, req.redirect_uri.as_deref())
        .await
        .map_err(|e| err(StatusCode::UNAUTHORIZED, e.to_string()))?;
    let token = st
        .auth
        .issue_token_for_principal(&user)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    st.db
        .add_audit(
            &user.email,
            "auth.gitlab_oauth_login",
            &user.id,
            json!({"role": user.role}),
        )
        .await;
    Ok(Json(json!({
        "access_token": token,
        "token_type": "bearer",
        "expires_in": st.cfg.auth_token_ttl_secs,
        "user": user
    })))
}

#[derive(serde::Deserialize)]
struct LdapLoginReq {
    username: String,
    password: String,
}

async fn auth_ldap_login(
    State(st): State<AppState>,
    Json(req): Json<LdapLoginReq>,
) -> ApiResult<Value> {
    let user = st
        .enterprise
        .authenticate_ldap(&req.username, &req.password)
        .await
        .map_err(|e| err(StatusCode::UNAUTHORIZED, e.to_string()))?;
    let token = st
        .auth
        .issue_token_for_principal(&user)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    st.db
        .add_audit(
            &user.email,
            "auth.ldap_login",
            &user.id,
            json!({"role": user.role}),
        )
        .await;
    Ok(Json(json!({
        "access_token": token,
        "token_type": "bearer",
        "expires_in": st.cfg.auth_token_ttl_secs,
        "user": user
    })))
}

async fn api_get_gitlab_oauth(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let cfg = st.enterprise.get_gitlab_oauth_config().await;
    Ok(Json(json!({
        "enabled": cfg.enabled,
        "client_id": cfg.client_id,
        "has_client_secret": !cfg.client_secret.is_empty(),
        "redirect_uri": cfg.redirect_uri,
        "scopes": cfg.scopes,
        "default_role": cfg.default_role,
    })))
}

async fn api_save_gitlab_oauth(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<GitLabOAuthConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let saved = st
        .enterprise
        .save_gitlab_oauth_config(req)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &user.email,
            "integration.gitlab_oauth_updated",
            "gitlab_oauth",
            json!({"enabled": saved.enabled}),
        )
        .await;
    Ok(Json(
        json!({"ok": true, "enabled": saved.enabled, "client_id": saved.client_id, "redirect_uri": saved.redirect_uri}),
    ))
}

async fn api_get_ldap(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    Ok(Json(
        serde_json::to_value(st.enterprise.get_ldap_config().await).unwrap_or(json!({})),
    ))
}

async fn api_save_ldap(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LdapConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let saved = st
        .enterprise
        .save_ldap_config(req)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &user.email,
            "integration.ldap_updated",
            &saved.host,
            json!({"enabled": saved.enabled, "port": saved.port}),
        )
        .await;
    Ok(Json(serde_json::to_value(saved).unwrap_or(json!({}))))
}

async fn api_test_ldap(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LdapConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let res = st
        .enterprise
        .test_ldap_connection(&req)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(res))
}

async fn api_get_feishu(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let cfg = st.enterprise.get_feishu_config().await;
    Ok(Json(json!({
        "enabled": cfg.enabled,
        "webhook_url": cfg.webhook_url,
        "has_signing_secret": !cfg.signing_secret.is_empty(),
        "notify_approval": cfg.notify_approval,
        "notify_review": cfg.notify_review,
        "notify_heal": cfg.notify_heal,
        "notify_rollback": cfg.notify_rollback,
        "notify_slo": cfg.notify_slo,
    })))
}

async fn api_save_feishu(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<FeishuConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let saved = st
        .enterprise
        .save_feishu_config(req)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &user.email,
            "integration.feishu_updated",
            "feishu",
            json!({"enabled": saved.enabled}),
        )
        .await;
    Ok(Json(json!({"ok": true, "enabled": saved.enabled})))
}

async fn api_test_feishu(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<FeishuConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let mut eff = req;
    if eff.signing_secret.trim().is_empty() {
        eff.signing_secret = st.enterprise.get_feishu_config().await.signing_secret;
    }
    let res = st
        .enterprise
        .send_feishu_card(
            &eff,
            language::t("Shipwright 通知测试", "Shipwright notification test"),
            "green",
            &localized!(
                "{} 发起了通知测试。",
                "{} sent a test notification.",
                user.email
            ),
            "/feed",
        )
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(res))
}

// ---------- Per-Repo RBAC Endpoints ----------

async fn api_v3_list_users(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let mut items: Vec<Value> = st
        .auth
        .public_users()
        .into_iter()
        .map(|u| json!({"id": u.id, "email": u.email, "name": u.name, "role": u.role, "auth_source": "env_local", "is_active": true}))
        .collect();
    if let Ok(db_users) = st.db.list_enterprise_users().await {
        items.extend(db_users);
    }
    Ok(Json(json!({"items": items})))
}

#[derive(serde::Deserialize)]
struct UpsertUserReq {
    email: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_dev_role_s")]
    role: String,
    #[serde(default = "default_local_src")]
    auth_source: String,
    #[serde(default)]
    password: String,
    #[serde(default = "default_active_true")]
    is_active: bool,
}
fn default_dev_role_s() -> String {
    "developer".to_string()
}
fn default_local_src() -> String {
    "local".to_string()
}
fn default_active_true() -> bool {
    true
}

async fn api_v3_upsert_user(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpsertUserReq>,
) -> ApiResult<Value> {
    let actor = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &actor, 0, RepoPerm::ManagePolicy).await?;
    let hash = if !req.password.trim().is_empty() {
        bcrypt::hash(req.password.trim(), 10)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    } else {
        String::new()
    };
    let saved = st
        .db
        .upsert_enterprise_user(
            &req.email,
            if req.name.trim().is_empty() {
                &req.email
            } else {
                &req.name
            },
            &req.role,
            &req.auth_source,
            &hash,
            req.is_active,
        )
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &actor.email,
            "rbac.user_upserted",
            &req.email,
            json!({"role": req.role, "is_active": req.is_active}),
        )
        .await;
    Ok(Json(saved))
}

async fn api_v3_list_rbac(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .db
        .list_rbac_bindings()
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

#[derive(serde::Deserialize)]
struct UpsertRbacReq {
    user_email: String,
    #[serde(default)]
    gitlab_project_id: i64,
    #[serde(default = "default_dev_role_s")]
    role: String,
    #[serde(default)]
    can_review: Option<bool>,
    #[serde(default)]
    can_merge: Option<bool>,
    #[serde(default)]
    can_deploy_staging: Option<bool>,
    #[serde(default)]
    can_deploy_prod: Option<bool>,
    #[serde(default)]
    can_rollback: Option<bool>,
    #[serde(default)]
    can_manage_policy: Option<bool>,
}

async fn api_v3_upsert_rbac(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpsertRbacReq>,
) -> ApiResult<Value> {
    let actor = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &actor, 0, RepoPerm::ManagePolicy).await?;
    let (dr, dm, dds, ddp, drb, dmp) = crate::enterprise::default_role_perms(&req.role);
    let saved = st
        .db
        .upsert_rbac_binding(
            &req.user_email,
            req.gitlab_project_id,
            &req.role,
            req.can_review.unwrap_or(dr),
            req.can_merge.unwrap_or(dm),
            req.can_deploy_staging.unwrap_or(dds),
            req.can_deploy_prod.unwrap_or(ddp),
            req.can_rollback.unwrap_or(drb),
            req.can_manage_policy.unwrap_or(dmp),
        )
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &actor.email,
            "rbac.binding_upserted",
            &req.user_email,
            saved.clone(),
        )
        .await;
    Ok(Json(saved))
}

async fn api_v3_delete_rbac(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let actor = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &actor, 0, RepoPerm::ManagePolicy).await?;
    let deleted = st
        .db
        .delete_rbac_binding(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &actor.email,
            "rbac.binding_deleted",
            &id,
            json!({"deleted": deleted}),
        )
        .await;
    Ok(Json(json!({"deleted": deleted})))
}

// ---------- Multi-Provider Git (GitLab / GitHub) ----------

async fn api_v3_list_git_providers(
    State(st): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let mut items = vec![json!({
        "id": "builtin_gitlab",
        "kind": "gitlab",
        "name": "Primary GitLab (Built-in)",
        "api_url": st.cfg.gitlab_url,
        "public_url": st.cfg.gitlab_public_url,
        "has_token": !st.cfg.gitlab_token.is_empty(),
        "enabled": true,
        "builtin": true,
    })];
    if let Ok(extra) = st.db.list_git_providers(false).await {
        items.extend(extra);
    }
    Ok(Json(json!({"items": items})))
}

#[derive(serde::Deserialize)]
struct UpsertGitProviderReq {
    #[serde(default)]
    id: Option<String>,
    kind: String,
    name: String,
    api_url: String,
    #[serde(default)]
    public_url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    webhook_secret: String,
    #[serde(default)]
    default_owner: String,
    #[serde(default = "default_active_true")]
    enabled: bool,
}

async fn api_v3_upsert_git_provider(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpsertGitProviderReq>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let kind = req.kind.trim().to_lowercase();
    if !matches!(kind.as_str(), "gitlab" | "github") {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "kind must be gitlab or github",
        ));
    }
    let saved = st
        .db
        .upsert_git_provider(
            req.id.as_deref(),
            &kind,
            req.name.trim(),
            req.api_url.trim(),
            if req.public_url.trim().is_empty() {
                req.api_url.trim()
            } else {
                req.public_url.trim()
            },
            req.token.trim(),
            req.webhook_secret.trim(),
            req.default_owner.trim(),
            req.enabled,
        )
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &user.email,
            "git_provider.saved",
            &req.name,
            json!({"kind": kind, "api_url": req.api_url}),
        )
        .await;
    Ok(Json(saved))
}

async fn api_v3_delete_git_provider(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM github_projects j JOIN repositories r ON r.gitlab_project_id=j.pid WHERE provider_id=$1)").bind(&id).fetch_one(&st.db.pool).await.map_err(|e|db_err(e.into()))?{return Err(err(StatusCode::CONFLICT,"provider still in use"))}
    sqlx::query("DELETE FROM github_projects WHERE provider_id=$1 AND NOT EXISTS(SELECT 1 FROM repositories WHERE gitlab_project_id=pid)").bind(&id).execute(&st.db.pool).await.map_err(|e|db_err(e.into()))?;
    let n = st
        .db
        .delete_git_provider(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"deleted": n})))
}

async fn api_v3_test_git_provider(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    if id == "builtin_gitlab" {
        return Ok(Json(st.gitlab.health().await));
    }
    let raw = st
        .db
        .get_git_provider_raw(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "provider not found"))?;
    let cfg = MultiGitClient::from_db_value(&raw);
    let res = st
        .git_providers
        .test_connection(&cfg)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(res))
}

async fn api_v3_git_provider_repos(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    if id == "builtin_gitlab" {
        let projs = st
            .gitlab
            .list_projects()
            .await
            .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
        return Ok(Json(json!({"items": projs})));
    }
    let raw = st
        .db
        .get_git_provider_raw(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "provider not found"))?;
    let cfg = MultiGitClient::from_db_value(&raw);
    let items = st
        .git_providers
        .list_repositories(&cfg)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

async fn connect_github(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let pid = github::Github::connect(
        &st.db.pool,
        &id,
        body["repository"].as_str().unwrap_or("").trim(),
    )
    .await
    .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    api_connect_repo(
        State(st),
        headers,
        Json(ConnectRepoRequest {
            gitlab_project_id: pid,
            register_webhook: true,
            index_now: true,
            deployment: Default::default(),
        }),
    )
    .await
}
async fn github_webhook(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> ApiResult<Value> {
    let denied = || err(StatusCode::UNAUTHORIZED, "invalid GitHub delivery");
    let provider = q.get("provider").ok_or_else(denied)?;
    let event = headers
        .get("x-github-event")
        .and_then(|x| x.to_str().ok())
        .ok_or_else(denied)?
        .to_string();
    let sig = headers
        .get("x-hub-signature-256")
        .and_then(|x| x.to_str().ok())
        .ok_or_else(denied)?;
    let b: Value =
        serde_json::from_slice(&body).map_err(|_| err(StatusCode::BAD_REQUEST, "invalid JSON"))?;
    let (pid,secret):(i64,String)=sqlx::query_as("SELECT pid,webhook_secret FROM github_projects j JOIN git_providers g ON g.id=j.provider_id WHERE provider_id=$1 AND remote_id=$2 AND lower(full_name)=lower($3) AND enabled AND kind='github'").bind(provider).bind(b["repository"]["id"].as_i64()).bind(b["repository"]["full_name"].as_str()).fetch_optional(&st.db.pool).await.map_err(|e|db_err(e.into()))?.ok_or_else(denied)?;
    if secret.is_empty() || !verify_github_signature(&secret, &body, sig) {
        return Err(denied());
    }
    let p = &b["pull_request"];
    let r = &b["workflow_run"];
    let payload = match event.as_str() {
        "pull_request" => {
            let action = match b["action"].as_str() {
                Some("opened") => "open",
                Some("reopened") => "reopen",
                Some("synchronize") => "update",
                Some("closed") => "close",
                _ => "ignore",
            };
            json!({"object_kind":"merge_request","object_attributes":{"iid":b["number"],"action":action,"source_branch":p["head"]["ref"],"fork":p["head"]["repo"]["id"]!=b["repository"]["id"],"last_commit":{"id":p["head"]["sha"]},"updated_at":p["updated_at"]}})
        }
        "workflow_run"
            if b["action"] == "completed"
                && r["head_repository"]["id"] == b["repository"]["id"] =>
        {
            json!({"object_kind":"pipeline","merge_request":{"iid":r["pull_requests"][0]["number"]},"object_attributes":{"id":r["id"],"sha":r["head_sha"],"status":match r["conclusion"].as_str(){Some("success")=>"success",Some("failure"|"timed_out")=>"failed",_=>"ignored"}}})
        }
        "push"
            if b["deleted"] != true
                && b["ref"]
                    == format!(
                        "refs/heads/{}",
                        b["repository"]["default_branch"].as_str().unwrap_or("")
                    ) =>
        {
            json!({"object_kind":"push","after":b["after"]})
        }
        _ => return Ok(Json(json!({"accepted":true,"action":"ignored"}))),
    };
    queue_hook(st, headers, payload, pid, event, "github-webhook").await
}

// ---------- Ephemeral k8s Job Container Sandbox ----------

async fn api_v3_list_sandbox_jobs(
    State(st): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .db
        .list_sandbox_jobs(25)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(
        json!({"items": items, "namespace": st.cfg.k8s_sandbox_namespace}),
    ))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RunSandboxJobReq {
    gitlab_project_id: i64,
    #[serde(default = "default_main_ref")]
    git_ref: String,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    command: Option<String>,
}
fn default_main_ref() -> String {
    "main".to_string()
}

async fn api_v3_run_sandbox_job(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RunSandboxJobReq>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, req.gitlab_project_id, RepoPerm::Review).await?;
    let background = false;
    dispatch(&st, &user.email, Task::Sandbox { req }, background).await
}

// ---------- Native k3s Canary Progressive Rollout ----------

#[derive(serde::Serialize, serde::Deserialize)]
struct CanaryReq {
    git_ref: String,
    #[serde(default = "default_canary_weight")]
    weight_pct: i64,
}
fn default_canary_weight() -> i64 {
    25
}

async fn api_v3_start_canary(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<CanaryReq>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(
        &st,
        &user,
        rel.gitlab_project_id,
        if rel.environment == "production" {
            RepoPerm::DeployProd
        } else {
            RepoPerm::DeployStaging
        },
    )
    .await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Canary(req),
        },
        false,
    )
    .await
}

async fn api_v3_promote_canary(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(
        &st,
        &user,
        rel.gitlab_project_id,
        if rel.environment == "production" {
            RepoPerm::DeployProd
        } else {
            RepoPerm::DeployStaging
        },
    )
    .await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Promote,
        },
        false,
    )
    .await
}

async fn api_v3_abort_canary(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    let rel = st
        .db
        .get_release(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "release not found"))?;
    require_repo_perm(&st, &user, rel.gitlab_project_id, RepoPerm::Rollback).await?;
    dispatch(
        &st,
        &user.email,
        Task::Delivery {
            id,
            action: Action::Abort,
        },
        false,
    )
    .await
}

// ---------- Runtime SLO Observability & Auto-Rollback ----------

async fn api_v3_get_slo_config(State(st): State<AppState>, headers: HeaderMap) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    Ok(Json(
        serde_json::to_value(st.models.slo.get_config().await.map_err(db_err)?)
            .unwrap_or(json!({})),
    ))
}

async fn api_v3_save_slo_config(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SloConfig>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::ManagePolicy).await?;
    let saved = st
        .models
        .slo
        .save_config(req)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.db
        .add_audit(
            &user.email,
            "slo.config_updated",
            "slo_watchdog",
            serde_json::to_value(&saved).unwrap_or(json!({})),
        )
        .await;
    Ok(Json(serde_json::to_value(saved).unwrap_or(json!({}))))
}

async fn api_v3_list_slo_snapshots(
    State(st): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let _ = require_auth(&st, &headers).await?;
    let items = st
        .db
        .list_slo_snapshots(40)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"items": items})))
}

#[derive(serde::Deserialize)]
struct EvaluateSloReq {
    #[serde(default)]
    simulate_breach: bool,
}

async fn api_v3_evaluate_slo(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<EvaluateSloReq>,
) -> ApiResult<Value> {
    let user = require_auth(&st, &headers).await?;
    require_repo_perm(&st, &user, 0, RepoPerm::Rollback).await?;
    dispatch(
        &st,
        &user.email,
        Task::Slo {
            simulate: req.simulate_breach,
        },
        false,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn preview_forwards_original_path_and_query() {
        for (input, expected) in [
            ("/previews/ns/svc", "/"),
            ("/previews/ns/svc/?lang=en", "/?lang=en"),
            (
                "/previews/ns/svc/path%2Fitem?q=a%2Bb&q=2&empty=",
                "/path%2Fitem?q=a%2Bb&q=2&empty=",
            ),
            ("/previews/ns/svc/page/detail", "/page/detail"),
        ] {
            assert_eq!(preview_path(&input.parse().unwrap()), expected);
        }
    }

    #[test]
    fn no_implicit_admin_without_configured_users() {
        for raw in ["", "[]", "invalid", "[{}]"] {
            let auth = AuthService::new(uuid::Uuid::new_v4().to_string(), raw, 60);
            assert!(auth.public_users().is_empty());
        }
    }

    #[test]
    fn test_auth_login_validate_revoke() {
        let hash = bcrypt::hash("s3cret-pass", 4).unwrap();
        let users = json!([{
            "id": "u1",
            "email": "ops@acme.local",
            "name": "Ops",
            "role": "admin",
            "tenant_id": "acme",
            "permissions": ["*"],
            "is_active": true,
            "password_hash": hash
        }])
        .to_string();
        let svc = AuthService::new(
            "super-secret-key-at-least-32-chars-long".into(),
            &users,
            3600,
        );
        let (tok, principal) = svc.authenticate("ops@acme.local", "s3cret-pass").unwrap();
        assert_eq!(principal.email, "ops@acme.local");
        assert!(svc.validate(&tok).is_ok());
        assert!(svc.authenticate("ops@acme.local", "wrong").is_err());
        svc.revoke(&tok);
        assert!(svc.validate(&tok).is_err());
    }

    #[cfg(feature = "integration")]
    #[sqlx::test]
    async fn test_postgres_roundtrip_and_revisions(pool: sqlx::PgPool) {
        let db = Database { pool };
        let policy = PolicyConfig {
            auto_deploy_min_confidence: 0.82,
            ..PolicyConfig::default()
        };
        db.save_policy(&policy).await.unwrap();
        let loaded = db.get_policy().await.unwrap();
        assert!((loaded.auto_deploy_min_confidence - 0.82).abs() < 1e-6);

        assert_eq!(
            db.next_release_revision(42, "root-demo-staging")
                .await
                .unwrap(),
            1
        );
        let rel = db
            .save_release(&crate::models::ReleaseRecord {
                id: String::new(),
                repo_id: None,
                gitlab_project_id: 42,
                project_path: "root/demo".into(),
                environment: "staging".into(),
                git_ref: "main".into(),
                commit_sha: "abcdef123456".into(),
                mr_iid: None,
                namespace: "shipwright-staging".into(),
                deployment_name: "root-demo-staging".into(),
                service_name: "root-demo-staging".into(),
                configmap_name: "cm-1".into(),
                revision: 1,
                previous_release_id: None,
                preview_url: Some("/previews/shipwright-staging/root-demo-staging/".into()),
                status: "healthy".into(),
                decision: json!({"verdict": "auto_approved"}),
                approval_status: "not_required".into(),
                approved_by: None,
                approval_comment: None,
                smoke_result: json!({"ok": true}),
                pod_status: json!({}),
                rollback_reason: None,
                created_at: String::new(),
                updated_at: String::new(),
            })
            .await
            .unwrap();
        assert_eq!(
            db.next_release_revision(42, "root-demo-staging")
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            db.current_for(42, "shipwright-staging", "root-demo-staging")
                .await
                .unwrap()
                .unwrap()
                .id,
            rel.id
        );
    }

    #[test]
    fn test_sandbox_security_guards() {
        let dir = tempdir().unwrap();
        let sbx = SandboxManager::new(dir.path().to_path_buf(), "http://127.0.0.1:8088");
        assert!(sbx.write_file(dir.path(), "../escape.py", "x").is_err());
        assert!(sbx.write_file(dir.path(), "/etc/passwd", "x").is_err());
        let fixture = format!("+api_key = 'sk-{}'", "1234567890abcdef");
        assert!(sbx.diff_contains_secret(&fixture));
        assert!(!sbx.diff_contains_secret("+x = 42"));
        assert!(sbx
            .run_test_command(
                dir.path(),
                &["python3".into(), "-c".into(), "print(1)".into()]
            )
            .is_err());
    }
}
