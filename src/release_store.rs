//! A release is history; execution attempts are leased separately. No network I/O under a row lock.
use crate::{
    db::Database,
    models::{new_id, now_iso, ReleaseRecord as Release},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sqlx::{types::Json, PgConnection};

async fn lock(conn: &mut PgConnection, r: &Release) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("{}/{}", r.namespace, r.deployment_name))
        .execute(&mut *conn)
        .await?;
    ensure!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM releases WHERE namespace=$1 AND deployment_name=$2 AND
        (gitlab_project_id<>$3 OR environment<>$4 OR mr_iid IS DISTINCT FROM $5 AND environment='preview'))")
        .bind(&r.namespace).bind(&r.deployment_name).bind(r.gitlab_project_id).bind(&r.environment).bind(r.mr_iid)
        .fetch_one(conn).await?,"deployment name collision");
    Ok(())
}

async fn current(conn: &mut PgConnection, r: &Release) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT id FROM releases WHERE namespace=$1 AND deployment_name=$2 AND status IN ('healthy','live','degraded') FOR UPDATE")
        .bind(&r.namespace).bind(&r.deployment_name).fetch_optional(conn).await?)
}

async fn begin(conn: &mut PgConnection, r: &Release, kind: &str, actor: &str) -> Result<String> {
    let operation = new_id("op");
    if kind == "destroy" {
        sqlx::query("UPDATE deployment_attempts a SET status='cancelled',finished_at=now() FROM deployment_ops o
            WHERE o.operation=a.operation AND o.namespace=$1 AND o.deployment_name=$2 AND o.kind<>'destroy'")
            .bind(&r.namespace).bind(&r.deployment_name).execute(&mut *conn).await?;
        sqlx::query("DELETE FROM deployment_ops WHERE namespace=$1 AND deployment_name=$2 AND kind<>'destroy'")
            .bind(&r.namespace).bind(&r.deployment_name).execute(&mut *conn).await?;
    }
    if matches!(
        kind,
        "deploy" | "approve" | "rollback" | "canary_start" | "approve_canary"
    ) {
        ensure!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM canaries c JOIN releases r ON r.id=c.release_id
            WHERE r.namespace=$1 AND r.deployment_name=$2 AND c.state->>'active'='true')"
            )
            .bind(&r.namespace)
            .bind(&r.deployment_name)
            .fetch_one(&mut *conn)
            .await?,
            "finish the current canary first"
        );
    }
    ensure!(sqlx::query("INSERT INTO deployment_ops VALUES($1,$2,$3,$4,$5,now()+interval '30 minutes') ON CONFLICT DO NOTHING")
        .bind(&r.namespace).bind(&r.deployment_name).bind(&operation).bind(&r.id).bind(kind).execute(&mut *conn).await?.rows_affected()==1,
        "another operation is active for this deployment");
    sqlx::query(
        "INSERT INTO deployment_attempts(operation,release_id,kind,actor) VALUES($1,$2,$3,$4)",
    )
    .bind(&operation)
    .bind(&r.id)
    .bind(kind)
    .bind(actor)
    .execute(conn)
    .await?;
    Ok(operation)
}

async fn finish(conn: &mut PgConnection, op: &str, ok: bool, detail: &Value) -> Result<()> {
    ensure!(
        sqlx::query("DELETE FROM deployment_ops WHERE operation=$1 AND expires_at>now()")
            .bind(op)
            .execute(&mut *conn)
            .await?
            .rows_affected()
            == 1,
        "operation revoked or expired"
    );
    sqlx::query(
        "UPDATE deployment_attempts SET status=$2, detail=$3, finished_at=now() WHERE operation=$1",
    )
    .bind(op)
    .bind(if ok { "succeeded" } else { "failed" })
    .bind(detail)
    .execute(conn)
    .await?;
    Ok(())
}

impl Database {
    pub async fn get_release(&self, id: &str) -> Result<Option<Release>> {
        Ok(sqlx::query_as("SELECT * FROM release_view WHERE id=$1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }
    pub async fn release(&self, id: &str) -> Result<Release> {
        self.get_release(id).await?.context("release not found")
    }
    /// Keep logs, boot bundles and full decision records out of polling responses.
    pub async fn release_cards(
        &self,
        pid: Option<i64>,
        env: Option<&str>,
        history: bool,
    ) -> Result<Vec<Value>> {
        let cards=sqlx::query_scalar::<_, Value>("SELECT jsonb_build_object(
           'id',r.id,'gitlab_project_id',r.gitlab_project_id,'project_path',r.project_path,'environment',r.environment,
           'deployment_name',r.deployment_name,'namespace',r.namespace,'commit_sha',r.commit_sha,'git_ref',r.git_ref,
           'mr_iid',r.mr_iid,'revision',r.revision,'status',r.status,'created_at',r.created_at,'updated_at',r.updated_at,
           'previous_release_id',r.previous_release_id,'previous_revision',prev.revision,'preview_url',r.preview_url,
           'decision',CASE WHEN r.status='waiting_approval' THEN jsonb_build_object(
             'plan',r.decision->'plan','ci_status',r.decision->'ci_status','pipeline_id',r.decision->'pipeline_id',
             'diff_known',r.decision->'diff_known','requested_by',r.decision->'requested_by','reasons',r.decision->'reasons',
             'dimensions',r.decision->'dimensions','coverage',r.decision->'coverage','overall_risk',r.decision->'overall_risk',
             'auto_deploy_safe_probability',r.decision->'auto_deploy_safe_probability',
             'needs_human_probability',r.decision->'needs_human_probability')
             ELSE jsonb_build_object('expiry_reason',r.decision->'expiry_reason') END,
           'smoke_result',jsonb_build_object('ok',r.smoke_result->'ok','canary',r.smoke_result->'canary',
             'needs_reconciliation',r.smoke_result->'needs_reconciliation','error',r.smoke_result->'error'),
           'snapshot_verified',a.verified_at IS NOT NULL,
           'rollback_target',CASE WHEN prev.status='superseded' AND prev.environment=r.environment AND prev.namespace=r.namespace
             AND prev.gitlab_project_id=r.gitlab_project_id AND prev.deployment_name=r.deployment_name AND prev.revision<r.revision
             AND prev.smoke_result->'ok'='true' AND prev.commit_sha~'^[0-9a-fA-F]{40}([0-9a-fA-F]{24})?$' THEN
                CASE WHEN a.verified_at IS NOT NULL THEN 'verified'
                   WHEN r.environment='staging' AND coalesce(trim(repo.deploy_image),'')='' THEN 'legacy' ELSE 'missing' END
             ELSE 'none' END)
           FROM release_view r LEFT JOIN releases prev ON prev.id=r.previous_release_id
           LEFT JOIN release_artifacts a ON a.release_id=prev.id
           LEFT JOIN repositories repo ON repo.gitlab_project_id=r.gitlab_project_id
           WHERE ($1::bigint IS NULL OR r.gitlab_project_id=$1) AND ($2::text IS NULL OR r.environment=$2)
           AND $3=(r.status NOT IN ('live','healthy','degraded','waiting_approval','deploying','needs_reconciliation'))
           ORDER BY r.created_at DESC, r.revision DESC LIMIT CASE WHEN $3 THEN 80 END")
           .bind(pid).bind(env).bind(history).fetch_all(&self.pool).await?;
        Ok(cards)
    }

    pub async fn list_releases(
        &self,
        pid: Option<i64>,
        env: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Release>> {
        Ok(sqlx::query_as("SELECT * FROM release_view WHERE ($1::bigint IS NULL OR gitlab_project_id=$1) AND ($2::text IS NULL OR environment=$2)
            ORDER BY created_at DESC,revision DESC LIMIT $3").bind(pid).bind(env).bind(limit).fetch_all(&self.pool).await?)
    }
    pub async fn current_releases(
        &self,
        pid: Option<i64>,
        env: Option<&str>,
        pending: bool,
    ) -> Result<Vec<Release>> {
        Ok(sqlx::query_as("SELECT * FROM release_view WHERE ($1::bigint IS NULL OR gitlab_project_id=$1) AND ($2::text IS NULL OR environment=$2)
            AND CASE WHEN $3 THEN status IN ('waiting_approval','deploying') ELSE status IN ('live','healthy','degraded') END ORDER BY created_at DESC")
            .bind(pid).bind(env).bind(pending).fetch_all(&self.pool).await?)
    }
    pub async fn current_for(&self, pid: i64, ns: &str, name: &str) -> Result<Option<Release>> {
        Ok(sqlx::query_as("SELECT * FROM release_view WHERE gitlab_project_id=$1 AND namespace=$2 AND deployment_name=$3 AND status IN ('live','healthy','degraded')")
            .bind(pid).bind(ns).bind(name).fetch_optional(&self.pool).await?)
    }
    pub async fn reserve_release(
        &self,
        mut r: Release,
        actor: &str,
        promoting: bool,
        proposal: Option<&Value>,
    ) -> Result<(Release, Option<String>)> {
        let mut tx = self.pool.begin().await?;
        lock(&mut tx, &r).await?;
        ensure!(
            current(&mut tx, &r).await? == r.previous_release_id,
            "live revision changed during evaluation"
        );
        if r.status == "waiting_approval" {
            let proposal = proposal.context("approval needs an immutable manifest")?;
            if let Some(existing)=sqlx::query_as::<_,Release>("SELECT r.* FROM releases r JOIN release_artifacts a ON a.release_id=r.id
                WHERE r.namespace=$1 AND r.deployment_name=$2 AND r.commit_sha=$3 AND r.status='waiting_approval'
                AND r.previous_release_id IS NOT DISTINCT FROM $4 AND r.decision->'plan'=$5 AND a.manifest=$6 AND a.verified_at IS NULL
                ORDER BY r.revision DESC LIMIT 1 FOR UPDATE OF r")
                .bind(&r.namespace).bind(&r.deployment_name).bind(&r.commit_sha).bind(&r.previous_release_id)
                .bind(&r.decision["plan"]).bind(proposal).fetch_optional(&mut *tx).await? {
                    tx.commit().await?;
                    return Ok((existing,None))
            }
        }
        r.revision=sqlx::query_scalar("SELECT COALESCE(MAX(revision),0)+1 FROM releases WHERE namespace=$1 AND deployment_name=$2")
            .bind(&r.namespace).bind(&r.deployment_name).fetch_one(&mut *tx).await?;
        r.created_at = now_iso();
        r.updated_at = r.created_at.clone();
        sqlx::query("INSERT INTO releases SELECT * FROM jsonb_populate_record(NULL::releases,$1)")
            .bind(Json(&r))
            .execute(&mut *tx)
            .await?;
        if let Some(draft) = proposal {
            sqlx::query(
                "INSERT INTO release_artifacts(release_id,manifest,verified_at) VALUES($1,$2,NULL)",
            )
            .bind(&r.id)
            .bind(draft)
            .execute(&mut *tx)
            .await?;
        }
        let op = if r.status == "deploying" {
            if promoting {
                ensure!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM canaries WHERE release_id=$1 AND state->>'active'='true' AND state->>'canary_sha'=$2 AND state->>'ready'='true')")
                  .bind(&r.previous_release_id).bind(&r.commit_sha).fetch_one(&mut *tx).await?,"candidate changed");
            }
            Some(
                begin(
                    &mut tx,
                    &r,
                    if promoting { "promote" } else { "deploy" },
                    actor,
                )
                .await?,
            )
        } else {
            None
        };
        tx.commit().await?;
        Ok((r, op))
    }

    pub async fn claim_operation(&self, r: &Release, kind: &str, actor: &str) -> Result<String> {
        let mut tx = self.pool.begin().await?;
        lock(&mut tx, r).await?;
        let live = current(&mut tx, r).await?;
        if matches!(kind, "approve" | "approve_canary" | "approve_promotion") {
            ensure!(
                live == r.previous_release_id && r.status == "waiting_approval",
                "approval is stale"
            );
            if kind == "approve_promotion" {
                ensure!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM canaries WHERE release_id=$1 AND state->>'active'='true'
                    AND state->>'ready'='true' AND state->>'canary_deployment'=$2 AND state->>'canary_sha'=$3)")
                    .bind(&live).bind(r.decision["plan"]["candidate"].as_str()).bind(&r.commit_sha).fetch_one(&mut *tx).await?,
                    "candidate changed, request promotion again");
            }
            ensure!(sqlx::query("UPDATE releases SET status='deploying', approval_status='approved',approved_by=$2,approval_comment=$3,updated_at=$4
                    WHERE id=$1 AND status='waiting_approval'").bind(&r.id).bind(actor).bind(&r.approval_comment).bind(now_iso())
                    .execute(&mut *tx).await?.rows_affected()==1,"release is no longer pending");
        } else if kind == "destroy" {
            ensure!(r.environment=="preview" && sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS (SELECT 1 FROM releases WHERE namespace=$1 AND deployment_name=$2 AND revision>$3 AND status IN ('deploying','live','healthy','degraded'))")
                .bind(&r.namespace).bind(&r.deployment_name).bind(r.revision).fetch_one(&mut *tx).await?,"preview superseded");
        } else {
            ensure!(
                live.as_deref() == Some(&r.id),
                "release is no longer current"
            );
        }
        let op = begin(&mut tx, r, kind, actor).await?;
        tx.commit().await?;
        Ok(op)
    }

    pub async fn op_valid(&self, op: &str) -> Result<()> {
        ensure!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM deployment_ops WHERE operation=$1 AND expires_at>now())")
           .bind(op).fetch_one(&self.pool).await?,"operation revoked or expired");
        Ok(())
    }

    pub async fn finish_failure(
        &self,
        op: &str,
        r: &Release,
        error: &str,
        applied: bool,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let detail = json!({"ok":false,"error":error});
        finish(&mut tx, op, false, &detail).await?;
        let now = now_iso();
        sqlx::query("UPDATE releases SET status=$4, smoke_result=$2, updated_at=$3 WHERE id=$1 AND status='deploying'")
            .bind(&r.id).bind(&detail).bind(&now).bind(if applied {"needs_reconciliation"} else {"failed"}).execute(&mut *tx).await?;
        // A successful API mutation followed by a failed verification invalidates even the old health badge.
        if applied {
            sqlx::query("UPDATE releases SET status='degraded', updated_at=$3,
                smoke_result=smoke_result || jsonb_build_object('ok',false,'needs_reconciliation',true,'operation',$4::text,'error',$5::text)
                WHERE namespace=$1 AND deployment_name=$2 AND status IN ('live','healthy','degraded')")
                .bind(&r.namespace).bind(&r.deployment_name).bind(now).bind(op).bind(error).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn draft_manifest(&self, id: &str) -> Result<Value> {
        sqlx::query_scalar(
            "SELECT manifest FROM release_artifacts WHERE release_id=$1 AND verified_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .context("approval snapshot unavailable, request a new release")
    }
    pub async fn expire_request(&self, id: &str, reason: &str) -> Result<()> {
        sqlx::query("UPDATE releases SET status='expired',approval_status='expired',updated_at=$2,decision=decision||jsonb_build_object('expiry_reason',$3::text) WHERE id=$1 AND status='waiting_approval'")
            .bind(id).bind(now_iso()).bind(reason).execute(&self.pool).await?;
        Ok(())
    }
    pub async fn artifact(&self, id: &str) -> Result<Option<Value>> {
        Ok(sqlx::query_scalar("SELECT manifest FROM release_artifacts WHERE release_id=$1 AND verified_at IS NOT NULL")
            .bind(id).fetch_optional(&self.pool).await?)
    }

    pub async fn activate(
        &self,
        op: &str,
        r: &Release,
        manifest: &Value,
        rollback: Option<(&str, &str)>,
        promotion: bool,
    ) -> Result<Release> {
        let mut tx = self.pool.begin().await?;
        lock(&mut tx, r).await?;
        finish(
            &mut tx,
            op,
            true,
            &json!({"target":r.id,"sha":r.commit_sha,"smoke":r.smoke_result}),
        )
        .await?;
        let old = current(&mut tx, r).await?;
        let now = now_iso();
        if let Some((id, reason)) = rollback {
            ensure!(old.as_deref() == Some(id), "rollback superseded");
            sqlx::query("UPDATE releases SET status='rolled_back',rollback_reason=$2,updated_at=$3 WHERE id=$1")
                .bind(id).bind(reason).bind(&now).execute(&mut *tx).await?;
        } else {
            ensure!(old == r.previous_release_id, "release superseded");
            sqlx::query("UPDATE releases SET status='superseded',updated_at=$2 WHERE id=$1")
                .bind(&old)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
        }
        if promotion {
            sqlx::query("INSERT INTO canaries(release_id,state,manifest) SELECT $1,state||'{\"cleanup_pending\":true}'::jsonb,manifest FROM canaries WHERE release_id=$2
                ON CONFLICT (release_id) DO UPDATE SET state=excluded.state,manifest=excluded.manifest,updated_at=now()")
                .bind(&r.id).bind(&old).execute(&mut *tx).await?;
            sqlx::query("UPDATE canaries SET state=state||'{\"active\":false,\"promoted\":true}'::jsonb,updated_at=now() WHERE release_id=$1")
                .bind(&old).execute(&mut *tx).await?;
        }
        let saved=sqlx::query_as("UPDATE releases SET status='healthy', configmap_name=$2,preview_url=$3,smoke_result=$4,pod_status=$5,updated_at=$6
            WHERE id=$1 AND status=$7 RETURNING *")
            .bind(&r.id).bind(&r.configmap_name).bind(&r.preview_url).bind(&r.smoke_result).bind(&r.pod_status).bind(&now)
            .bind(if rollback.is_some(){"superseded"}else{"deploying"}).fetch_one(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO release_artifacts VALUES($1,$2,now()) ON CONFLICT(release_id) DO UPDATE SET
              manifest=EXCLUDED.manifest,verified_at=now() WHERE release_artifacts.verified_at IS NULL",
        )
        .bind(&r.id)
        .bind(manifest)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE releases SET status='expired',approval_status='expired',updated_at=$3,
            decision=decision||'{\"expiry_reason\":\"baseline_changed\"}'::jsonb
            WHERE namespace=$1 AND deployment_name=$2 AND status='waiting_approval' AND previous_release_id IS DISTINCT FROM $4")
            .bind(&r.namespace).bind(&r.deployment_name).bind(&now).bind(&r.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE releases SET status='superseded', updated_at=$3 WHERE namespace=$1 AND deployment_name=$2
            AND status='needs_reconciliation' AND id<>$4")
            .bind(&r.namespace).bind(&r.deployment_name).bind(&now).bind(&r.id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM slo_counters WHERE release_id=$1 OR release_id=$2")
            .bind(&old)
            .bind(&r.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(saved)
    }
    pub async fn finish_destroy(&self, op: &str, r: &Release) -> Result<Release> {
        let mut tx = self.pool.begin().await?;
        lock(&mut tx, r).await?;
        finish(&mut tx, op, true, &json!({})).await?;
        sqlx::query("UPDATE releases SET status='destroyed',updated_at=$3 WHERE namespace=$1 AND deployment_name=$2 AND environment='preview'
            AND (status IN ('healthy','degraded','live','deploying','waiting_approval','needs_reconciliation') OR id=$4)")
            .bind(&r.namespace).bind(&r.deployment_name).bind(now_iso()).bind(&r.id).execute(&mut *tx).await?;
        tx.commit().await?;
        self.release(&r.id).await
    }
    pub async fn record_probe(
        &self,
        r: &Release,
        mut smoke: Value,
        pods: Value,
    ) -> Result<Release> {
        let mut tx = self.pool.begin().await?;
        lock(&mut tx, r).await?;
        let disputed = r.smoke_result["needs_reconciliation"] == true;
        let healthy = smoke["ok"] == true;
        if disputed && !healthy {
            smoke["needs_reconciliation"] = json!(true);
            smoke["operation"] = r.smoke_result["operation"].clone();
        }
        let now = now_iso();
        ensure!(sqlx::query("UPDATE releases SET status=$2,smoke_result=$3,pod_status=$4,updated_at=$5 WHERE id=$1 AND status IN ('healthy','live','degraded')
            AND updated_at=$6 AND NOT EXISTS(SELECT 1 FROM deployment_ops WHERE namespace=$7 AND deployment_name=$8)")
            .bind(&r.id).bind(if healthy {"healthy"} else {"degraded"}).bind(smoke).bind(pods).bind(&now).bind(&r.updated_at).bind(&r.namespace).bind(&r.deployment_name)
            .execute(&mut *tx).await?.rows_affected()==1,"probe is stale");
        if disputed && healthy {
            // A verified return to the previous revision closes the unverified attempt.
            sqlx::query(
                "UPDATE releases SET status='failed',updated_at=$3 WHERE namespace=$1
                AND deployment_name=$2 AND status='needs_reconciliation'",
            )
            .bind(&r.namespace)
            .bind(&r.deployment_name)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM slo_counters WHERE release_id=$1")
                .bind(&r.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.release(&r.id).await
    }
    pub async fn save_canary(
        &self,
        op: &str,
        id: &str,
        state: &Value,
        manifest: &Value,
        done: Option<bool>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        if let Some(success) = done {
            sqlx::query("UPDATE releases SET status=$2,updated_at=$3 WHERE id=(SELECT release_id FROM deployment_ops
                WHERE operation=$1 AND kind='approve_canary') AND status='deploying'")
                .bind(op).bind(if success{"canary_approved"}else{"failed"}).bind(now_iso()).execute(&mut *tx).await?;
            if state["active"] == false || state["ready"] == true && success {
                sqlx::query("UPDATE releases SET status='expired',approval_status='expired',updated_at=$2,decision=decision||'{\"expiry_reason\":\"candidate_changed\"}'::jsonb
                    WHERE status='waiting_approval' AND previous_release_id=$1 AND decision->'plan'->>'kind' IN ('canary','promotion')")
                    .bind(id).bind(now_iso()).execute(&mut *tx).await?;
            }
            finish(&mut tx, op, success, state).await?
        } else {
            ensure!(sqlx::query("SELECT 1 FROM deployment_ops WHERE operation=$1 AND expires_at>now() FOR UPDATE").bind(op).fetch_optional(&mut *tx).await?.is_some(),"expired canary operation");
        }
        sqlx::query("INSERT INTO canaries VALUES($1,$2,$3,now()) ON CONFLICT(release_id) DO UPDATE SET state=excluded.state,manifest=excluded.manifest,updated_at=now()")
            .bind(id).bind(state).bind(manifest).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(all(test, feature = "integration"))]
impl Database {
    pub async fn save_release(&self, r: &Release) -> Result<Release> {
        let mut r = r.clone();
        if r.id.is_empty() {
            r.id = new_id("rel")
        }
        if r.created_at.is_empty() {
            r.created_at = now_iso()
        }
        r.updated_at = now_iso();
        Ok(sqlx::query_as(
            "INSERT INTO releases SELECT * FROM jsonb_populate_record(NULL::releases,$1)
            ON CONFLICT(id) DO UPDATE SET status=excluded.status RETURNING *",
        )
        .bind(Json(r))
        .fetch_one(&self.pool)
        .await?)
    }
    pub async fn next_release_revision(&self, pid: i64, dep: &str) -> Result<i64> {
        Ok(sqlx::query_scalar("SELECT coalesce(max(revision),0)+1 FROM releases WHERE gitlab_project_id=$1 AND deployment_name=$2")
            .bind(pid).bind(dep).fetch_one(&self.pool).await?)
    }
}
