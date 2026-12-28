use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

pub fn new_id(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{hex}")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyConfig {
    #[serde(default = "default_auto_deploy_min")]
    pub auto_deploy_min_confidence: f64,
    #[serde(default = "default_human_approval_threshold")]
    pub human_approval_threshold: f64,
    #[serde(default = "default_true")]
    pub require_prod_approval: bool,
    #[serde(default = "default_true")]
    pub auto_retry_flake: bool,
    #[serde(default = "default_true")]
    pub auto_heal_regression: bool,
    #[serde(default = "default_true")]
    pub auto_preview_mr: bool,
    #[serde(default = "default_true")]
    pub block_on_failed_ci: bool,
}

fn default_auto_deploy_min() -> f64 {
    0.75
}
fn default_human_approval_threshold() -> f64 {
    0.55
}
fn default_true() -> bool {
    true
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            auto_deploy_min_confidence: 0.75,
            human_approval_threshold: 0.55,
            require_prod_approval: true,
            auto_retry_flake: true,
            auto_heal_regression: true,
            auto_preview_mr: true,
            block_on_failed_ci: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct RepositoryRecord {
    pub id: String,
    pub gitlab_project_id: i64,
    pub path_with_namespace: String,
    pub name: String,
    pub default_branch: String,
    pub web_url: String,
    pub http_url: String,
    pub webhook_id: Option<i64>,
    pub indexed_commit_sha: Option<String>,
    pub indexed_chunks: i64,
    pub indexed_nodes: i64,
    pub indexed_edges: i64,
    pub indexed_at: Option<String>,
    pub deploy_image: Option<String>,
    pub deploy_port: i64,
    pub health_path: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct MrReviewRecord {
    pub id: String,
    pub repo_id: Option<String>,
    pub gitlab_project_id: i64,
    pub project_path: String,
    pub mr_iid: i64,
    pub title: String,
    pub source_branch: String,
    pub target_branch: String,
    pub commit_sha: String,
    pub author: String,
    pub web_url: String,
    pub status: String,
    pub verdict: String,
    pub summary: String,
    pub findings: Value,
    pub impact: Value,
    pub decision: Value,
    pub gitlab_note_id: Option<i64>,
    pub model_used: String,
    pub duration_ms: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct CiHealRecord {
    pub id: String,
    pub repo_id: Option<String>,
    pub gitlab_project_id: i64,
    pub project_path: String,
    pub pipeline_id: i64,
    pub job_id: Option<i64>,
    pub job_name: String,
    pub git_ref: String,
    pub commit_sha: String,
    pub mr_iid: Option<i64>,
    pub status: String,
    pub triage: Value,
    pub root_cause: String,
    pub failure_excerpt: String,
    pub similar_failures: Value,
    pub fix_branch: Option<String>,
    pub fix_mr_iid: Option<i64>,
    pub fix_mr_url: Option<String>,
    pub patch_diff: String,
    pub test_output: String,
    pub verified: bool,
    pub model_used: String,
    pub duration_ms: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReleaseRecord {
    pub id: String,
    pub repo_id: Option<String>,
    pub gitlab_project_id: i64,
    pub project_path: String,
    pub environment: String,
    pub git_ref: String,
    pub commit_sha: String,
    pub mr_iid: Option<i64>,
    pub namespace: String,
    pub deployment_name: String,
    pub service_name: String,
    pub configmap_name: String,
    pub revision: i64,
    pub previous_release_id: Option<String>,
    pub preview_url: Option<String>,
    pub status: String,
    pub decision: Value,
    pub approval_status: String,
    pub approved_by: Option<String>,
    pub approval_comment: Option<String>,
    pub smoke_result: Value,
    pub pod_status: Value,
    pub rollback_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct MemoryRecord {
    pub id: String,
    pub kind: String,
    pub gitlab_project_id: i64,
    pub project_path: String,
    pub title: String,
    pub summary: String,
    pub files: Vec<String>,
    pub root_cause: String,
    pub resolution: String,
    pub qdrant_point_id: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct AuditLogRecord {
    pub id: String,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub details: Value,
    pub created_at: String,
}

// ------------------------------------------------------------------
// API Request DTOs
// ------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ConnectRepoRequest {
    pub gitlab_project_id: i64,
    #[serde(default = "default_true")]
    pub register_webhook: bool,
    #[serde(default = "default_true")]
    pub index_now: bool,
    #[serde(flatten)]
    pub deployment: DeploymentPatch,
}

// On resync an omitted field must leave the stored value alone. An explicit
// null (or empty string) clears the image, just like PUT /repos/:id/config.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DeploymentPatch {
    #[serde(
        default,
        deserialize_with = "explicit_image",
        skip_serializing_if = "Option::is_none"
    )]
    pub deploy_image: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_port: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_path: Option<String>,
}

fn explicit_image<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    <Option<String> as serde::Deserialize>::deserialize(d)
        .map(|v| Some(v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerReviewRequest {
    pub gitlab_project_id: i64,
    pub mr_iid: i64,
    #[serde(default = "default_true")]
    pub post_to_gitlab: bool,
    #[serde(default)]
    pub async_mode: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerHealRequest {
    pub gitlab_project_id: i64,
    pub pipeline_id: i64,
    pub job_id: Option<i64>,
    pub mr_iid: Option<i64>,
    #[serde(default)]
    pub async_mode: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TriggerIssueCodeRequest {
    pub gitlab_project_id: i64,
    pub title: String,
    pub description: String,
    pub issue_iid: Option<i64>,
    pub base_branch: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateReleaseRequest {
    pub gitlab_project_id: i64,
    #[serde(default = "default_env")]
    pub environment: String,
    #[serde(default = "default_ref")]
    pub git_ref: String,
    pub commit_sha: Option<String>,
    pub mr_iid: Option<i64>,
    #[serde(default = "default_ci_status")]
    pub ci_status: String,
}

fn default_env() -> String {
    "staging".to_string()
}
fn default_ref() -> String {
    "main".to_string()
}
fn default_ci_status() -> String {
    "unknown".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApprovalActionRequest {
    #[serde(default)]
    pub comment: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RollbackRequest {
    #[serde(default = "default_rollback_reason")]
    pub reason: String,
    pub target_release_id: Option<String>,
}

fn default_rollback_reason() -> String {
    "Manual rollback triggered by operator".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RecordIncidentRequest {
    pub gitlab_project_id: i64,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub root_cause: String,
    #[serde(default)]
    pub resolution: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MemorySearchRequest {
    pub query: String,
    #[serde(default = "default_collection")]
    pub collection: String,
    pub gitlab_project_id: Option<i64>,
    #[serde(default = "default_top_k")]
    pub top_k: usize,
    #[serde(default = "default_true")]
    pub use_rerank: bool,
}

fn default_collection() -> String {
    "all".to_string()
}
fn default_top_k() -> usize {
    6
}
