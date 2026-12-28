use std::env;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub app_name: String,
    pub app_version: String,
    pub bind_addr: String,

    // Storage & sandbox
    pub db_path: PathBuf,
    pub workspace_root: PathBuf,

    // Auth
    pub auth_secret: String,
    pub auth_users_json: String,
    pub auth_token_ttl_secs: i64,

    // GitLab
    pub gitlab_url: String,
    pub gitlab_public_url: String,
    pub gitlab_token: String,
    pub gitlab_webhook_secret: String,
    pub webhook_callback_url: String,

    // A100 7-capability stack
    pub muse_base_url: String,
    pub muse_model: String,
    pub muse_api_key: String,

    pub qwen_base_url: String,
    pub qwen_model: String,
    pub qwen_api_key: String,

    pub decision_url: String,
    pub decision_api_key: String,

    pub embed_url: String,
    pub embed_model: String,

    pub rerank_url: String,
    pub rerank_model: String,

    pub qdrant_url: String,
    pub qdrant_prefix: String,

    pub neo4j_url: String,

    // Kubernetes Real CD
    pub k8s_preview_namespace: String,
    pub k8s_staging_namespace: String,
    pub k8s_prod_namespace: String,
    pub k8s_sandbox_namespace: String,
    pub k8s_python_image: String,
    pub public_base_url: String,

    // Enterprise OAuth defaults (overridable via UI / PostgreSQL)
    pub gitlab_oauth_client_id: String,
    pub gitlab_oauth_client_secret: String,
    pub gitlab_oauth_redirect_uri: String,
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            app_name: "Shipwright".to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            bind_addr: env_or("SHIPWRIGHT_BIND_ADDR", "0.0.0.0:8080"),

            db_path: PathBuf::from(env_or("CICD_DB_PATH", "/data/state/shipwright.db")),
            workspace_root: PathBuf::from(env_or("CICD_DEV_WORKSPACE_ROOT", "/data/workspaces")),

            auth_secret: env_or("CICD_AUTH_SECRET", ""),
            auth_users_json: env_or("CICD_AUTH_USERS_JSON", ""),
            auth_token_ttl_secs: env_or("CICD_AUTH_TOKEN_TTL_SECONDS", "86400")
                .parse()
                .unwrap_or(86400),

            gitlab_url: env_or("CICD_GITLAB_URL", "http://127.0.0.1:8088"),
            gitlab_public_url: env_or("CICD_GITLAB_PUBLIC_URL", "http://127.0.0.1:8088"),
            gitlab_token: env_or("CICD_GITLAB_TOKEN", ""),
            gitlab_webhook_secret: env_or("CICD_GITLAB_WEBHOOK_SECRET", ""),
            webhook_callback_url: env_or(
                "CICD_WEBHOOK_CALLBACK_URL",
                "http://127.0.0.1:8080/webhooks/gitlab",
            ),

            muse_base_url: env_or("SHIPWRIGHT_MUSE_BASE_URL", ""),
            muse_model: env_or("SHIPWRIGHT_MUSE_MODEL", ""),
            muse_api_key: env_or("SHIPWRIGHT_MUSE_API_KEY", ""),

            qwen_base_url: env_or("SHIPWRIGHT_QWEN_BASE_URL", ""),
            qwen_model: env_or("SHIPWRIGHT_QWEN_MODEL", ""),
            qwen_api_key: env_or("SHIPWRIGHT_QWEN_API_KEY", ""),

            decision_url: env_or("SHIPWRIGHT_DECISION_URL", ""),
            decision_api_key: env_or("SHIPWRIGHT_DECISION_API_KEY", ""),

            embed_url: env_or("SHIPWRIGHT_EMBED_URL", ""),
            embed_model: env_or("SHIPWRIGHT_EMBED_MODEL", ""),

            rerank_url: env_or("SHIPWRIGHT_RERANK_URL", ""),
            rerank_model: env_or("SHIPWRIGHT_RERANK_MODEL", ""),

            qdrant_url: env_or("SHIPWRIGHT_QDRANT_URL", "http://127.0.0.1:6333"),
            qdrant_prefix: env_or("SHIPWRIGHT_QDRANT_PREFIX", "byrag_cicd"),

            neo4j_url: env_or(
                "SHIPWRIGHT_NEO4J_URL",
                "http://127.0.0.1:7474/db/neo4j/tx/commit",
            ),

            k8s_preview_namespace: env_or(
                "SHIPWRIGHT_K8S_PREVIEW_NAMESPACE",
                "shipwright-previews",
            ),
            k8s_staging_namespace: env_or("SHIPWRIGHT_K8S_STAGING_NAMESPACE", "shipwright-staging"),
            k8s_prod_namespace: env_or("SHIPWRIGHT_K8S_PROD_NAMESPACE", "shipwright-prod"),
            k8s_sandbox_namespace: env_or(
                "SHIPWRIGHT_K8S_SANDBOX_NAMESPACE",
                "shipwright-sandboxes",
            ),
            k8s_python_image: env_or("SHIPWRIGHT_K8S_PYTHON_IMAGE", "python:3.12-slim"),
            public_base_url: env_or("SHIPWRIGHT_PUBLIC_BASE_URL", "http://127.0.0.1:8080"),
            gitlab_oauth_client_id: env_or("SHIPWRIGHT_GITLAB_OAUTH_CLIENT_ID", ""),
            gitlab_oauth_client_secret: env_or("SHIPWRIGHT_GITLAB_OAUTH_CLIENT_SECRET", ""),
            gitlab_oauth_redirect_uri: env_or(
                "SHIPWRIGHT_GITLAB_OAUTH_REDIRECT_URI",
                "http://127.0.0.1:3000/login",
            ),
        }
    }
}
