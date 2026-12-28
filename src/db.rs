use crate::models::*;
use anyhow::{Context, Result};
use serde_json::Value;
use sqlx::{postgres::PgPoolOptions, types::Json, PgPool};
use std::time::Duration;

pub struct Database {
    pub(crate) pool: PgPool,
}

pub type EnterpriseUser = (String, String, String, String, String, String, bool);

impl Database {
    pub async fn connect(url: &str) -> Result<Self> {
        let size = std::env::var("SHIPWRIGHT_DB_POOL_SIZE")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(10u32)
            .clamp(2, 100);
        let pool = PgPoolOptions::new()
            .max_connections(size)
            .acquire_timeout(Duration::from_secs(8))
            .test_before_acquire(true)
            .connect(url)
            .await
            .context("PostgreSQL connection failed")?;
        Ok(Self { pool })
    }
    pub async fn migrate(&self) -> Result<()> {
        sqlx::migrate!().run(&self.pool).await?;
        Ok(())
    }
    pub async fn ready(&self) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT pg_is_in_recovery() AND EXISTS (SELECT 1 FROM schedules WHERE name='slo')",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }
    pub async fn upsert_repository(
        &self,
        mut rec: RepositoryRecord,
        patch: DeploymentPatch,
    ) -> Result<RepositoryRecord> {
        let set_image = patch.deploy_image.is_some();
        let set_port = patch.deploy_port.is_some();
        let set_path = patch.health_path.is_some();
        if let Some(image) = patch.deploy_image {
            rec.deploy_image = image;
        }
        if let Some(port) = patch.deploy_port {
            rec.deploy_port = port;
        }
        if let Some(path) = patch.health_path {
            rec.health_path = path;
        }
        if rec.id.is_empty() {
            rec.id = new_id("repo");
        }
        rec.updated_at = now_iso();
        if rec.created_at.is_empty() {
            rec.created_at = rec.updated_at.clone();
        }
        Ok(sqlx::query_as("INSERT INTO repositories SELECT * FROM jsonb_populate_record(NULL::repositories,$1)
            ON CONFLICT(gitlab_project_id) DO UPDATE SET
            name=excluded.name, path_with_namespace=excluded.path_with_namespace, default_branch=excluded.default_branch,
            web_url=excluded.web_url, http_url=excluded.http_url, webhook_id=COALESCE(excluded.webhook_id,repositories.webhook_id),
            deploy_image=CASE WHEN $2 THEN excluded.deploy_image ELSE repositories.deploy_image END,
            deploy_port=CASE WHEN $3 THEN excluded.deploy_port ELSE repositories.deploy_port END,
            health_path=CASE WHEN $4 THEN excluded.health_path ELSE repositories.health_path END,
            updated_at=excluded.updated_at
            RETURNING *").bind(Json(rec)).bind(set_image).bind(set_port).bind(set_path).fetch_one(&self.pool).await?)
    }
    pub async fn update_deploy_config(
        &self,
        pid: i64,
        image: Option<Option<String>>,
        port: Option<i64>,
        probe: Option<&str>,
    ) -> Result<RepositoryRecord> {
        Ok(sqlx::query_as("UPDATE repositories SET deploy_image=CASE WHEN $2 THEN $3 ELSE deploy_image END,
            deploy_port=COALESCE($4,deploy_port),health_path=COALESCE($5,health_path),updated_at=$6 WHERE gitlab_project_id=$1 RETURNING *")
            .bind(pid).bind(image.is_some()).bind(image.flatten()).bind(port).bind(probe).bind(now_iso()).fetch_one(&self.pool).await?)
    }
    pub async fn get_repository_by_gitlab_id(&self, pid: i64) -> Result<Option<RepositoryRecord>> {
        Ok(
            sqlx::query_as("SELECT * FROM repositories WHERE gitlab_project_id=$1")
                .bind(pid)
                .fetch_optional(&self.pool)
                .await?,
        )
    }
    pub async fn list_repositories(&self) -> Result<Vec<RepositoryRecord>> {
        Ok(sqlx::query_as(
            "SELECT * FROM repositories ORDER BY created_at DESC, gitlab_project_id DESC",
        )
        .fetch_all(&self.pool)
        .await?)
    }
    pub async fn add_memory(&self, m: &MemoryRecord) -> Result<MemoryRecord> {
        let mut rec = m.clone();
        if rec.id.is_empty() {
            rec.id = new_id("mem");
        }
        if rec.created_at.is_empty() {
            rec.created_at = now_iso();
        }
        Ok(sqlx::query_as("INSERT INTO delivery_memory SELECT * FROM jsonb_populate_record(NULL::delivery_memory,$1) RETURNING *")
            .bind(Json(rec)).fetch_one(&self.pool).await?)
    }
    pub async fn list_memory(&self, kind: Option<&str>, limit: i64) -> Result<Vec<MemoryRecord>> {
        Ok(sqlx::query_as("SELECT * FROM delivery_memory WHERE $1::text IS NULL OR kind=$1 ORDER BY created_at DESC LIMIT $2")
            .bind(kind).bind(limit).fetch_all(&self.pool).await?)
    }
    pub async fn get_setting_json(&self, key: &str) -> Result<Option<Value>> {
        Ok(
            sqlx::query_scalar("SELECT value_json FROM policy_settings WHERE key=$1")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?,
        )
    }
    pub async fn set_setting_json(&self, key: &str, val: &Value) -> Result<()> {
        sqlx::query("INSERT INTO policy_settings(key,value_json,updated_at) VALUES($1,$2,$3) ON CONFLICT(key)
            DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at")
            .bind(key).bind(val).bind(now_iso()).execute(&self.pool).await?;
        Ok(())
    }
    pub async fn get_policy(&self) -> Result<PolicyConfig> {
        if let Some(policy) = crate::activity::policy() {
            return Ok(policy);
        }
        Ok(self
            .get_setting_json("default")
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }
    pub async fn save_policy(&self, policy: &PolicyConfig) -> Result<PolicyConfig> {
        self.set_setting_json("default", &serde_json::to_value(policy)?)
            .await?;
        Ok(policy.clone())
    }
    pub async fn add_audit(&self, actor: &str, action: &str, target: &str, details: Value) {
        if let Err(e)=sqlx::query("INSERT INTO audit_logs(id,actor,action,target,details,created_at) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(new_id("aud")).bind(actor).bind(action).bind(target).bind(details).bind(now_iso()).execute(&self.pool).await{
            tracing::error!(%action, error=%e, "audit persistence failed");
        }
    }
    pub async fn list_audit_logs(&self, limit: i64) -> Result<Vec<AuditLogRecord>> {
        Ok(
            sqlx::query_as("SELECT * FROM audit_logs ORDER BY created_at DESC LIMIT $1")
                .bind(limit)
                .fetch_all(&self.pool)
                .await?,
        )
    }
    pub async fn remember_state(&self, kind: &str, id: &str, exp: i64) -> Result<()> {
        sqlx::query("INSERT INTO ephemeral_state VALUES ($1,$2,to_timestamp($3::bigint)) ON CONFLICT(kind,id) DO UPDATE SET expires_at=excluded.expires_at")
          .bind(kind).bind(id).bind(exp).execute(&self.pool).await?;
        Ok(())
    }
    pub async fn consume_state(&self, kind: &str, id: &str) -> Result<bool> {
        Ok(
            sqlx::query("DELETE FROM ephemeral_state WHERE kind=$1 AND id=$2 AND expires_at>now()")
                .bind(kind)
                .bind(id)
                .execute(&self.pool)
                .await?
                .rows_affected()
                == 1,
        )
    }
    pub async fn revoked(&self, id: &str) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ephemeral_state WHERE kind='revoked' AND id=$1 AND expires_at>now())")
            .bind(id).fetch_one(&self.pool).await?)
    }
    pub async fn upsert_enterprise_user(
        &self,
        email: &str,
        name: &str,
        role: &str,
        auth_source: &str,
        password_hash: &str,
        is_active: bool,
    ) -> Result<Value> {
        Ok(sqlx::query_scalar("INSERT INTO enterprise_users(id,email,name,role,auth_source,password_hash,is_active,created_at,updated_at)
          VALUES($1,$2,$3,$4,$5,$6,$7,$8,$8) ON CONFLICT(lower(email)) DO UPDATE SET
          name=coalesce(nullif(excluded.name,''),enterprise_users.name), role=excluded.role,auth_source=excluded.auth_source,
          password_hash=coalesce(nullif(excluded.password_hash,''),enterprise_users.password_hash), is_active=excluded.is_active,
          updated_at=excluded.updated_at RETURNING to_jsonb(enterprise_users)-'password_hash'")
          .bind(new_id("usr")).bind(email.trim()).bind(name.trim()).bind(role).bind(auth_source).bind(password_hash)
          .bind(is_active).bind(now_iso()).fetch_one(&self.pool).await?)
    }
    pub async fn get_enterprise_user(&self, email: &str) -> Result<Option<EnterpriseUser>> {
        Ok(sqlx::query_as("SELECT id,email,name,role,auth_source,password_hash,is_active FROM enterprise_users WHERE lower(email)=lower($1)")
            .bind(email.trim()).fetch_optional(&self.pool).await?)
    }
    pub async fn list_enterprise_users(&self) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT to_jsonb(u)-'password_hash' FROM enterprise_users u ORDER BY updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?)
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_rbac_binding(
        &self,
        email: &str,
        pid: i64,
        role: &str,
        review: bool,
        merge: bool,
        stage: bool,
        prod: bool,
        rollback: bool,
        policy: bool,
    ) -> Result<Value> {
        Ok(sqlx::query_scalar("INSERT INTO repo_rbac_bindings(id,user_email,gitlab_project_id,role,can_review,can_merge,can_deploy_staging,can_deploy_prod,can_rollback,can_manage_policy,updated_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(lower(user_email),gitlab_project_id) DO UPDATE SET
            role=excluded.role,can_review=excluded.can_review,can_merge=excluded.can_merge,can_deploy_staging=excluded.can_deploy_staging,
            can_deploy_prod=excluded.can_deploy_prod,can_rollback=excluded.can_rollback,can_manage_policy=excluded.can_manage_policy,updated_at=excluded.updated_at
            RETURNING to_jsonb(repo_rbac_bindings)").bind(new_id("rbac")).bind(email.trim()).bind(pid).bind(role)
            .bind(review).bind(merge).bind(stage).bind(prod).bind(rollback).bind(policy).bind(now_iso()).fetch_one(&self.pool).await?)
    }
    pub async fn list_rbac_bindings(&self) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT to_jsonb(b) FROM repo_rbac_bindings b ORDER BY updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?)
    }
    pub async fn delete_rbac_binding(&self, id: &str) -> Result<usize> {
        Ok(sqlx::query("DELETE FROM repo_rbac_bindings WHERE id=$1")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected() as usize)
    }
    pub async fn get_rbac_binding_for(&self, email: &str, pid: i64) -> Result<Option<Value>> {
        Ok(sqlx::query_scalar("SELECT to_jsonb(b) FROM repo_rbac_bindings b WHERE lower(user_email)=lower($1) AND gitlab_project_id IN ($2,0) ORDER BY gitlab_project_id DESC LIMIT 1")
            .bind(email.trim()).bind(pid).fetch_optional(&self.pool).await?)
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_git_provider(
        &self,
        id: Option<&str>,
        kind: &str,
        name: &str,
        api_url: &str,
        public_url: &str,
        token: &str,
        webhook_secret: &str,
        default_owner: &str,
        enabled: bool,
    ) -> Result<Value> {
        let id = id
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| new_id("gitp"));
        Ok(sqlx::query_scalar("INSERT INTO git_providers(id,kind,name,api_url,public_url,token,webhook_secret,default_owner,enabled,created_at,updated_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$10) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,name=excluded.name,
            api_url=excluded.api_url,public_url=excluded.public_url,token=COALESCE(NULLIF(excluded.token,''),git_providers.token),
            webhook_secret=COALESCE(NULLIF(excluded.webhook_secret,''),git_providers.webhook_secret),default_owner=excluded.default_owner,
            enabled=excluded.enabled,updated_at=excluded.updated_at RETURNING (to_jsonb(git_providers)-'token'-'webhook_secret')
            || jsonb_build_object('has_token',git_providers.token<>'','has_webhook_secret',git_providers.webhook_secret<>'')")
            .bind(id).bind(kind).bind(name).bind(api_url).bind(public_url).bind(token).bind(webhook_secret).bind(default_owner)
            .bind(enabled).bind(now_iso()).fetch_one(&self.pool).await?)
    }
    pub async fn list_git_providers(&self, include_secrets: bool) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar("SELECT (CASE WHEN $1 THEN to_jsonb(p) ELSE to_jsonb(p)-'token'-'webhook_secret' END)
            || jsonb_build_object('has_token',token<>'','has_webhook_secret',webhook_secret<>'') FROM git_providers p ORDER BY created_at DESC")
            .bind(include_secrets).fetch_all(&self.pool).await?)
    }
    pub async fn get_git_provider_raw(&self, id: &str) -> Result<Option<Value>> {
        Ok(
            sqlx::query_scalar("SELECT to_jsonb(p) FROM git_providers p WHERE id=$1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }
    pub async fn delete_git_provider(&self, id: &str) -> Result<usize> {
        Ok(sqlx::query("DELETE FROM git_providers WHERE id=$1")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected() as usize)
    }

    pub async fn save_mr_review(&self, r: &MrReviewRecord) -> Result<MrReviewRecord> {
        let mut rec = r.clone();
        if rec.id.is_empty() {
            rec.id = new_id("rev");
        }
        rec.updated_at = now_iso();
        if rec.created_at.is_empty() {
            rec.created_at = rec.updated_at.clone();
        }
        Ok(sqlx::query_as(
            "INSERT INTO mr_reviews SELECT * FROM jsonb_populate_record(NULL::mr_reviews,$1)
            ON CONFLICT(id) DO UPDATE SET repo_id=excluded.repo_id,
            gitlab_project_id=excluded.gitlab_project_id,
            project_path=excluded.project_path,
            mr_iid=excluded.mr_iid,
            title=excluded.title,
            source_branch=excluded.source_branch,
            target_branch=excluded.target_branch,
            commit_sha=excluded.commit_sha,
            author=excluded.author,
            web_url=excluded.web_url,
            status=excluded.status,
            verdict=excluded.verdict,
            summary=excluded.summary,
            findings=excluded.findings,
            impact=excluded.impact,
            decision=excluded.decision,
            gitlab_note_id=excluded.gitlab_note_id,
            model_used=excluded.model_used,
            duration_ms=excluded.duration_ms,
            updated_at=excluded.updated_at RETURNING *",
        )
        .bind(Json(rec))
        .fetch_one(&self.pool)
        .await?)
    }
    pub async fn get_mr_review(&self, id: &str) -> Result<Option<MrReviewRecord>> {
        Ok(sqlx::query_as("SELECT * FROM mr_reviews WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }
    pub async fn is_latest_review(&self, r: &MrReviewRecord) -> Result<bool> {
        let id = sqlx::query_scalar::<_, String>(
            "SELECT id FROM mr_reviews WHERE gitlab_project_id=$1 AND mr_iid=$2
            ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(r.gitlab_project_id)
        .bind(r.mr_iid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id.as_ref() == Some(&r.id))
    }
    pub async fn dashboard_counts(&self) -> Result<Value> {
        Ok(sqlx::query_scalar("SELECT jsonb_build_object(
        'reviews',(SELECT count(DISTINCT (gitlab_project_id,mr_iid)) FROM mr_reviews),
        'heals',(SELECT count(DISTINCT (gitlab_project_id,pipeline_id)) FROM ci_heals),
        'verified',(SELECT count(DISTINCT (gitlab_project_id,pipeline_id)) FROM ci_heals WHERE verified AND status='fix_mr_opened'),
        'retried',(SELECT count(*) FROM ci_heals WHERE status='retried_flake'),
        'memory',(SELECT count(*) FROM delivery_memory))").fetch_one(&self.pool).await?)
    }
    pub async fn review_summaries(&self, pid: Option<i64>, limit: i64) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar("SELECT jsonb_build_object('id',id,'gitlab_project_id',gitlab_project_id,'mr_iid',mr_iid,'title',title,
          'source_branch',source_branch,'target_branch',target_branch,'commit_sha',commit_sha,'web_url',web_url,'status',status,
          'summary',summary,'verdict',verdict,'duration_ms',duration_ms,'model_used',model_used,'updated_at',updated_at,'created_at',created_at,
          'writeback',decision->'writeback','coverage',decision->'coverage','author',author,
          'finding_count',CASE WHEN jsonb_typeof(findings)='array' THEN jsonb_array_length(findings) ELSE 0 END,
          'caller_count',CASE WHEN jsonb_typeof(impact#>'{graph,affected_files}')='array' THEN jsonb_array_length(impact#>'{graph,affected_files}') ELSE 0 END)
          FROM mr_reviews WHERE $1::bigint IS NULL OR gitlab_project_id=$1 ORDER BY created_at DESC,id DESC LIMIT $2")
            .bind(pid).bind(limit).fetch_all(&self.pool).await?)
    }
    pub async fn heal_summaries(&self, pid: Option<i64>, limit: i64) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar("SELECT jsonb_build_object('id',id,'gitlab_project_id',gitlab_project_id,'pipeline_id',pipeline_id,
          'job_id',job_id,'job_name',job_name,'status',status,'root_cause',root_cause,'fix_mr_url',fix_mr_url,'fix_mr_iid',fix_mr_iid,
          'verified',verified,'triage',triage-'agent','duration_ms',duration_ms,'created_at',created_at,'updated_at',updated_at)
          FROM ci_heals WHERE $1::bigint IS NULL OR gitlab_project_id=$1 ORDER BY created_at DESC LIMIT $2")
            .bind(pid).bind(limit).fetch_all(&self.pool).await?)
    }

    pub async fn save_ci_heal(&self, r: &CiHealRecord) -> Result<CiHealRecord> {
        let mut rec = r.clone();
        if rec.id.is_empty() {
            rec.id = new_id("heal");
        }
        rec.updated_at = now_iso();
        if rec.created_at.is_empty() {
            rec.created_at = rec.updated_at.clone();
        }
        Ok(sqlx::query_as(
            "INSERT INTO ci_heals SELECT * FROM jsonb_populate_record(NULL::ci_heals,$1)
            ON CONFLICT(id) DO UPDATE SET repo_id=excluded.repo_id,
            gitlab_project_id=excluded.gitlab_project_id,
            project_path=excluded.project_path,
            pipeline_id=excluded.pipeline_id,
            job_id=excluded.job_id,
            job_name=excluded.job_name,
            git_ref=excluded.git_ref,
            commit_sha=excluded.commit_sha,
            mr_iid=excluded.mr_iid,
            status=excluded.status,
            triage=excluded.triage,
            root_cause=excluded.root_cause,
            failure_excerpt=excluded.failure_excerpt,
            similar_failures=excluded.similar_failures,
            fix_branch=excluded.fix_branch,
            fix_mr_iid=excluded.fix_mr_iid,
            fix_mr_url=excluded.fix_mr_url,
            patch_diff=excluded.patch_diff,
            test_output=excluded.test_output,
            verified=excluded.verified,
            model_used=excluded.model_used,
            duration_ms=excluded.duration_ms,
            updated_at=excluded.updated_at RETURNING *",
        )
        .bind(Json(rec))
        .fetch_one(&self.pool)
        .await?)
    }
    pub async fn get_ci_heal(&self, id: &str) -> Result<Option<CiHealRecord>> {
        Ok(sqlx::query_as("SELECT * FROM ci_heals WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }
    #[cfg(all(test, feature = "integration"))]
    #[allow(dead_code)]
    pub async fn list_ci_heals(&self, pid: Option<i64>, limit: i64) -> Result<Vec<CiHealRecord>> {
        Ok(sqlx::query_as("SELECT * FROM ci_heals WHERE $1::bigint IS NULL OR gitlab_project_id=$1 ORDER BY created_at DESC LIMIT $2")
            .bind(pid).bind(limit).fetch_all(&self.pool).await?)
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn record_slo_snapshot(
        &self,
        release_id: &str,
        gitlab_project_id: i64,
        environment: &str,
        deployment_name: &str,
        error_rate_pct: f64,
        p99_latency_ms: Option<f64>,
        probe_max_ms: f64,
        samples: Option<i64>,
        prom_error_rate_pct: Option<f64>,
        breached: bool,
        consecutive_breaches: i64,
        action_taken: &str,
        detail: &str,
    ) -> Result<Value> {
        Ok(sqlx::query_scalar("INSERT INTO slo_snapshots(id,release_id,gitlab_project_id,environment,deployment_name,error_rate_pct,p99_latency_ms,prom_error_rate_pct,breached,consecutive_breaches,action_taken,detail,created_at,probe_max_ms,request_samples) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) RETURNING to_jsonb(slo_snapshots)")
          .bind(new_id("slo")).bind(release_id).bind(gitlab_project_id).bind(environment).bind(deployment_name).bind(error_rate_pct).bind(p99_latency_ms).bind(prom_error_rate_pct).bind(breached).bind(consecutive_breaches).bind(action_taken).bind(detail).bind(now_iso()).bind(probe_max_ms).bind(samples).fetch_one(&self.pool).await?)
    }
    pub async fn list_slo_snapshots(&self, limit: usize) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT to_jsonb(t) FROM slo_snapshots t ORDER BY created_at DESC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?)
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn record_sandbox_job(
        &self,
        gitlab_project_id: i64,
        project_path: &str,
        git_ref: &str,
        image: &str,
        command: &str,
        k8s_job_name: &str,
        status: &str,
        exit_code: i32,
        logs_tail: &str,
        duration_ms: i64,
    ) -> Result<Value> {
        Ok(sqlx::query_scalar("INSERT INTO sandbox_jobs(id,gitlab_project_id,project_path,git_ref,image,command,k8s_job_name,status,exit_code,logs_tail,duration_ms,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING to_jsonb(sandbox_jobs)")
          .bind(new_id("sjob")).bind(gitlab_project_id).bind(project_path).bind(git_ref).bind(image).bind(command).bind(k8s_job_name).bind(status).bind(exit_code).bind(logs_tail).bind(duration_ms).bind(now_iso()).fetch_one(&self.pool).await?)
    }
    pub async fn list_sandbox_jobs(&self, limit: usize) -> Result<Vec<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT to_jsonb(t) FROM sandbox_jobs t ORDER BY created_at DESC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?)
    }
}
