//! API submits typed commands. Workers own the expensive operations and use the same services as v3.
use crate::{db::Database, db_err, err, models::*, queue::Job, ApiResult, AppState};
use anyhow::{ensure, Context, Result};
use axum::{http::StatusCode, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::watch, time::sleep};
use tracing::{error, warn};

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Task {
    Review {
        req: TriggerReviewRequest,
        sha: Option<String>,
    },
    Publish {
        id: String,
    },
    Heal {
        req: TriggerHealRequest,
    },
    Fix {
        id: String,
        resolve: bool,
    },
    Diagnose {
        id: String,
    },
    Index {
        pid: i64,
        #[serde(default)]
        force: bool,
    },
    Pipeline {
        pid: i64,
        pipeline: i64,
        sha: String,
    },
    Issue {
        req: TriggerIssueCodeRequest,
    },
    Release {
        req: CreateReleaseRequest,
    },
    Delivery {
        id: String,
        action: Action,
    },
    Cleanup {
        pid: i64,
        iid: i64,
    },
    Sandbox {
        req: crate::RunSandboxJobReq,
    },
    Slo {
        simulate: bool,
    },
    Maintenance,
}
#[derive(Deserialize, Serialize)]
pub enum Action {
    Approve(String),
    Reject(String),
    Rollback(RollbackRequest),
    Refresh,
    Destroy,
    Canary(crate::CanaryReq),
    Promote,
    Abort,
}

pub fn environment_scope(pid: i64, env: &str, iid: Option<i64>) -> String {
    let key = if env == "preview" {
        iid.unwrap_or_default()
    } else {
        0
    };
    format!("delivery/{pid}/{env}/{key}")
}

pub fn preview(pid: i64, iid: i64, branch: &str, sha: &str) -> Task {
    Task::Release {
        req: CreateReleaseRequest {
            gitlab_project_id: pid,
            environment: "preview".into(),
            git_ref: branch.into(),
            commit_sha: Some(sha.into()),
            mr_iid: Some(iid),
            ci_status: "unknown".into(),
        },
    }
}

impl Task {
    fn publication_result(r: MrReviewRecord) -> Result<Value> {
        if r.decision["writeback"]
            .as_object()
            .is_some_and(|d| d.values().any(|v| v != "sent"))
        {
            let id = r.id;
            anyhow::bail!(
                "{}",
                crate::localized!(
                    "审查 {id} 已保存，回写未完成。请在审查页补发失败项。",
                    "Review {id} saved. Retry undelivered updates on the review page."
                )
            )
        }
        Ok(serde_json::to_value(r)?)
    }
    fn safe(&self) -> bool {
        matches!(
            self,
            Self::Pipeline { .. }
                | Self::Index { .. }
                | Self::Diagnose { .. }
                | Self::Maintenance
                | Self::Slo { simulate: true }
                | Self::Delivery {
                    action: Action::Refresh,
                    ..
                }
                | Self::Cleanup { .. }
        )
    }
    pub async fn submit(&self, db: &Database, actor: &str, key: Option<&str>) -> Result<String> {
        let scope = match self {
            Self::Review { req, .. } => format!("mr/{}/{}", req.gitlab_project_id, req.mr_iid),
            Self::Heal { req } => format!("ci/{}/{}", req.gitlab_project_id, req.pipeline_id),
            Self::Publish { id } | Self::Fix { id, .. } | Self::Diagnose { id } => {
                let r = db.get_mr_review(id).await?.context("missing review")?;
                format!("mr/{}/{}", r.gitlab_project_id, r.mr_iid)
            }
            Self::Pipeline { pid, .. } => format!("pipeline/{pid}"),
            Self::Index { pid, .. } => format!("index/{pid}"),
            Self::Issue { req } => format!(
                "issue/{}/{}",
                req.gitlab_project_id,
                req.issue_iid.unwrap_or(0)
            ),
            Self::Release { req } => {
                environment_scope(req.gitlab_project_id, &req.environment, req.mr_iid)
            }
            Self::Delivery { id, .. } => {
                let r = db.release(id).await?;
                environment_scope(r.gitlab_project_id, &r.environment, r.mr_iid)
            }
            Self::Cleanup { pid, iid } => environment_scope(*pid, "preview", Some(*iid)),
            Self::Sandbox { req } => format!("sandbox/{}", req.gitlab_project_id),
            Self::Slo { .. } => "system/slo".into(),
            Self::Maintenance => "system/maintenance".into(),
        };
        let mut task = serde_json::to_value(self)?;
        task["output_language"] = json!(crate::language::current());
        db.submit(&task, &scope, key, actor, self.safe()).await
    }

    async fn run(self, st: &AppState, actor: &str) -> Result<Value> {
        // One settings snapshot for the entire task, including every tool turn and retry within the call.
        let models = st.active_models().await?;
        match self {
            Self::Review { req, sha } => {
                let pid = req.gitlab_project_id;
                let iid = req.mr_iid;
                if let Some(sha) = sha {
                    let mr = st.gitlab.get_merge_request(pid, iid).await?;
                    if mr["sha"] != sha || mr["state"] != "opened" {
                        return Ok(json!({"status":"superseded"}));
                    }
                }
                // Review and index use different job scopes. Never start an inline rebuild
                // while the connect webhook or another MR is indexing the same repository.
                let indexed = st
                    .db
                    .get_repository_by_gitlab_id(pid)
                    .await?
                    .is_some_and(|r| r.indexed_at.is_some());
                if !models.memory.has_active_code(pid,indexed).await? &&
                    !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM jobs WHERE scope=$1 AND state IN ('queued','running'))")
                        .bind(format!("index/{pid}")).fetch_one(&st.db.pool).await? {
                    Self::Index{pid,force:false}.submit(&st.db,actor,None).await?;
                }
                let r = models
                    .reviewer
                    .review_mr(pid, iid, req.post_to_gitlab, actor)
                    .await?;
                if r.decision["coverage"]["complete"] == false
                    || r.decision["unverified_findings"].as_u64().unwrap_or(0) > 0
                {
                    anyhow::bail!("{}", r.summary)
                }
                if matches!(r.status.as_str(), "failed" | "incomplete") {
                    return Err(IncompleteReview(r.id).into());
                }
                Self::publication_result(r)
            }
            Self::Publish { id } => {
                Self::publication_result(models.reviewer.retry_writeback(&id, actor).await?)
            }
            Self::Heal { req } => Ok(serde_json::to_value(
                models
                    .healer
                    .heal_failed_pipeline(
                        req.gitlab_project_id,
                        req.pipeline_id,
                        req.job_id,
                        req.mr_iid,
                        actor,
                    )
                    .await?,
            )?),
            Self::Fix { id, resolve } => {
                ensure!(sqlx::query("UPDATE mr_reviews SET status='fixing',decision=decision||jsonb_build_object('active_job',$3::text),updated_at=$2 WHERE id=$1 AND status='completed' AND verdict NOT IN ('merged','closed')
                  AND NOT EXISTS(SELECT 1 FROM mr_reviews newer WHERE newer.gitlab_project_id=mr_reviews.gitlab_project_id
                    AND newer.mr_iid=mr_reviews.mr_iid AND (newer.created_at,newer.id)>(mr_reviews.created_at,mr_reviews.id))")
                  .bind(&id).bind(now_iso()).bind(crate::activity::job_id()).execute(&st.db.pool).await?.rows_affected()==1,"review not ready for a fix");
                let result = if resolve {
                    models.reviewer.resolve_merge_conflicts(&id, actor).await
                } else {
                    models.reviewer.apply_review_fixes(&id, actor).await
                };
                let meta = match &result {
                    Ok(val) => val
                        .get("agent")
                        .cloned()
                        .unwrap_or_else(|| json!({"status":"fixed"})),
                    Err(e) => json!({"status":"failed","error":e.to_string(),"at":now_iso()}),
                };
                sqlx::query("UPDATE mr_reviews SET status='completed',decision=jsonb_set(decision-'active_job','{last_ai_fix}',$2),updated_at=$3
                    WHERE id=$1 AND status='fixing' AND decision->>'active_job'=$4").bind(&id).bind(meta).bind(now_iso()).bind(crate::activity::job_id()).execute(&st.db.pool).await?;
                result
            }
            Self::Diagnose { id } => models.reviewer.diagnose_merge_conflicts(&id).await,
            Self::Pipeline { pid, pipeline, sha } => {
                for mr in st.gitlab.matching_merge_requests(pid, &sha).await? {
                    if mr["sha"] == sha && mr["fork"] != true {
                        let iid = mr["iid"].as_i64().context("missing MR iid")?;
                        let branch = mr["source_branch"].as_str().context("missing MR branch")?;
                        let key = format!("pipeline/{pid}/{pipeline}/{iid}/{sha}");
                        preview(pid, iid, branch, &sha)
                            .submit(&st.db, actor, Some(&key))
                            .await?;
                    }
                }
                Ok(json!({"status":"processed"}))
            }
            Self::Index { pid, force } => {
                let stats = models.memory.build_index(pid, None, force).await?;
                st.db
                    .add_audit(actor, "repo.indexed", &pid.to_string(), stats.clone())
                    .await;
                Ok(stats)
            }
            Self::Issue { req } => {
                models
                    .issue_coder
                    .implement_issue_to_mr(
                        req.gitlab_project_id,
                        &req.title,
                        &req.description,
                        req.issue_iid,
                        req.base_branch.as_deref(),
                        actor,
                    )
                    .await
            }
            Self::Release { req } => {
                if matches!(actor, "gitlab-webhook" | "github-webhook")
                    && req.environment == "preview"
                {
                    if !st.db.get_policy().await?.auto_preview_mr {
                        return Ok(json!({"status":"disabled"}));
                    }
                    if let (Some(iid), Some(sha)) = (req.mr_iid, req.commit_sha.as_deref()) {
                        let mr = st
                            .gitlab
                            .get_merge_request(req.gitlab_project_id, iid)
                            .await?;
                        if mr["state"] != "opened" || mr["sha"] != sha {
                            return Ok(json!({"status":"superseded"}));
                        }
                        // A later successful pipeline webhook will retry this exact MR head.
                        if st
                            .gitlab
                            .pipeline_for_sha(req.gitlab_project_id, sha)
                            .await?["status"]
                            != "success"
                        {
                            return Ok(json!({"status":"waiting_for_ci"}));
                        }
                        let live=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM releases WHERE gitlab_project_id=$1 AND environment='preview' AND mr_iid=$2 AND commit_sha=$3 AND status IN ('live','healthy','deploying','waiting_approval'))")
                            .bind(req.gitlab_project_id).bind(iid).bind(sha).fetch_one(&st.db.pool).await?;
                        if live {
                            return Ok(json!({"status":"already_deployed"}));
                        }
                    }
                }
                let r = models
                    .deployer
                    .create_and_maybe_deploy(
                        req.gitlab_project_id,
                        &req.environment,
                        &req.git_ref,
                        req.commit_sha.as_deref(),
                        req.mr_iid,
                        "unknown",
                        actor,
                        false,
                    )
                    .await?;
                Ok(serde_json::to_value(r)?)
            }
            Self::Delivery { id, action } => {
                let service = &models.deployer;
                let r = match action {
                    Action::Approve(c) => service.approve_and_deploy(&id, actor, &c).await?,
                    Action::Reject(c) => service.reject_release(&id, actor, &c).await?,
                    Action::Rollback(req) => {
                        return service
                            .rollback_release(
                                &id,
                                &req.reason,
                                actor,
                                req.target_release_id.as_deref(),
                            )
                            .await
                    }
                    Action::Refresh => service.refresh_live_status(&id).await?,
                    Action::Destroy => service.destroy_preview(&id, actor).await?,
                    Action::Canary(req) => {
                        service
                            .start_canary_rollout(&id, &req.git_ref, req.weight_pct, actor)
                            .await?
                    }
                    Action::Promote => service.promote_canary(&id, actor).await?,
                    Action::Abort => service.abort_canary(&id, actor).await?,
                };
                Ok(serde_json::to_value(r)?)
            }
            Self::Cleanup { pid, iid } => {
                let mr = st.gitlab.get_merge_request(pid, iid).await?;
                if !matches!(mr["state"].as_str(), Some("closed" | "merged")) {
                    return Ok(json!({"status":"skipped_open"}));
                }
                let ids=sqlx::query_scalar::<_,String>("SELECT DISTINCT ON(namespace,deployment_name) id FROM releases
                    WHERE gitlab_project_id=$1 AND mr_iid=$2 AND environment='preview'
                    AND status IN ('healthy','live','degraded','deploying','waiting_approval','needs_reconciliation','failed')
                    ORDER BY namespace,deployment_name,revision DESC").bind(pid).bind(iid).fetch_all(&st.db.pool).await?;
                for id in &ids {
                    models.deployer.destroy_preview(id, actor).await?;
                }
                Ok(json!({"destroyed_previews":ids.len()}))
            }
            Self::Sandbox { req } => {
                st.k8s_jobs
                    .run_repo_job(
                        req.gitlab_project_id,
                        &req.git_ref,
                        req.image.as_deref(),
                        req.command.as_deref(),
                    )
                    .await
            }
            Self::Slo { simulate } => {
                Ok(json!({"items":models.slo.evaluate_due(simulate,actor=="scheduler").await?}))
            }
            Self::Maintenance => {
                st.db.housekeeping().await?;
                let reconciled = reconcile_previews(st).await?;
                let cleaned = models.memory.clean_retired().await?;
                Ok(json!({"retired_indexes":cleaned,"previews_reconciled":reconciled}))
            }
        }
    }
}

#[derive(Debug)]
struct IncompleteReview(String);
impl std::fmt::Display for IncompleteReview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "incomplete review {}", self.0)
    }
}
impl std::error::Error for IncompleteReview {}

/// Short jobs retain their synchronous API response. Slow commands return a durable polling receipt.
pub async fn dispatch(
    st: &AppState,
    actor: &str,
    task: Task,
    background: bool,
) -> ApiResult<Value> {
    let id = task.submit(&st.db, actor, None).await.map_err(db_err)?;
    if !background {
        for _ in 0..20 {
            sleep(Duration::from_millis(250)).await;
            let Some(job) = st.db.job_status(&id, actor, false).await.map_err(db_err)? else {
                break;
            };
            match job["state"].as_str() {
                Some("succeeded") => return Ok(Json(job["result"].clone())),
                Some("failed" | "uncertain") => {
                    return Err(err(
                        StatusCode::CONFLICT,
                        job["error"].as_str().unwrap_or("任务失败"),
                    ))
                }
                _ => {}
            }
        }
    }
    Ok(Json(
        json!({"status":"queued","queued":true,"poll":!background,"job_id":id}),
    ))
}

async fn execute(st: &AppState, job: Job) -> Result<()> {
    let command = serde_json::from_value::<Task>(job.task.clone());
    let locale = serde_json::from_value(job.task["output_language"].clone())
        .unwrap_or(crate::language::Language::Zh); // Jobs enqueued by v4.0.
    let pid = job
        .scope
        .split('/')
        .nth(1)
        .and_then(|id| id.parse().ok())
        .unwrap_or(0);
    let fut = crate::language::scope(locale, async {
        let context = crate::activity::Activity::new(
            &st.db,
            &st.catalog,
            pid,
            Some(job.id.clone()),
            job.attempt,
        )
        .await?;
        crate::activity::CURRENT
            .scope(context, async {
                crate::activity::event("start", &job.scope).await;
                command?.run(st, &job.actor).await
            })
            .await
    });
    tokio::pin!(fut);
    let deadline = sleep(Duration::from_secs(1200));
    tokio::pin!(deadline);
    let (result, uncertain) = loop {
        tokio::select! {
            output=&mut fut=>break (output,false),
            _=&mut deadline=>break (Err(anyhow::anyhow!("job deadline exceeded")),!job.replay_safe),
            _=sleep(Duration::from_secs(15))=>{
                ensure!(tokio::time::timeout(Duration::from_secs(10),st.db.renew(&job)).await??,"worker lost lease");
            }
        }
    };
    match result {
        Ok(result) => {
            st.db
                .finish_job(&job, Some(result), None, false, false)
                .await
        }
        Err(e) => {
            warn!(job=%job.id,kind=%job.kind,attempt=job.attempt,error=%e,"task failed");
            let retry = job.replay_safe || e.is::<IncompleteReview>();
            st.db
                .finish_job(
                    &job,
                    None,
                    Some(&e.to_string().chars().take(1000).collect::<String>()),
                    uncertain,
                    retry,
                )
                .await
        }
    }
}

async fn consumer(st: AppState, owner: String, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        match st.db.claim(&owner).await {
            Ok(Some(job)) => {
                if let Err(e) = execute(&st, job).await {
                    error!(error=%e,"worker did not finalize task");
                }
                continue;
            }
            Err(e) => error!(error=%e,"claim failed"),
            Ok(None) => {}
        }
        tokio::select! {_=sleep(Duration::from_millis(500))=>{},_=stop.changed()=>break}
    }
}

pub async fn serve(st: AppState, role: String) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    let (shutdown, mut stop) = watch::channel(false);
    let mut handles = tokio::task::JoinSet::new();
    st.db.process_heartbeat(&id, &role).await?;
    let listener = tokio::net::TcpListener::bind(&st.cfg.bind_addr).await?;
    let probes = axum::Router::new()
        .route("/health/live", axum::routing::get(crate::health))
        .route("/health/ready", axum::routing::get(crate::readiness))
        .with_state(st.clone());
    handles.spawn(async move {
        if let Err(e) = axum::serve(listener, probes)
            .with_graceful_shutdown(async move {
                let _ = stop.changed().await;
            })
            .await
        {
            error!(error=%e,"probe server stopped");
        }
    });
    if role == "worker" {
        handles.spawn(crate::operations::deliver(st.clone(), shutdown.subscribe()));
        let slots = std::env::var("SHIPWRIGHT_WORKER_CONCURRENCY")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(2)
            .clamp(1, 32);
        for slot in 0..slots {
            handles.spawn(consumer(
                st.clone(),
                format!("{id}/{slot}"),
                shutdown.subscribe(),
            ));
        }
    }
    let mut tick = tokio::time::interval(Duration::from_secs(if role == "scheduler" {
        3
    } else {
        10
    }));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let signal = crate::stop_signal();
    tokio::pin!(signal);
    let abnormal = loop {
        tokio::select! {
            _=&mut signal=>break false,
            _=handles.join_next()=>break true,
            _=tick.tick()=>{
                if let Err(e)=st.db.process_heartbeat(&id,&role).await{error!(error=%e,"heartbeat failed");continue}
                if role=="scheduler"{
                    if let Err(e)=schedule(&st).await{error!(error=%e,"scheduling failed")}
                }
            }
        }
    };
    let _ = shutdown.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(100), async {
        while handles.join_next().await.is_some() {}
    })
    .await;
    let _ = sqlx::query("DELETE FROM process_heartbeats WHERE id=$1")
        .bind(id)
        .execute(&st.db.pool)
        .await;
    ensure!(!abnormal, "unexpected process loop exit");
    Ok(())
}
/// The provider has already confirmed the merge. Enqueue both follow-ups atomically,
/// independent of any later refresh of PR metadata. A scheduler retries a failed dispatch.
pub async fn dispatch_merged(db: &Database, id: &str) -> Result<Option<String>> {
    let mut tx = db.pool.begin().await?;
    let row = sqlx::query_as::<_, (i64, i64, String, String)>(
        "SELECT pid,iid,actor,language FROM merge_followups
            WHERE review_id=$1 AND dispatched_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((pid, iid, actor, lang)) = row else {
        return Ok(None);
    };
    let cleanup = crate::queue::enqueue(
        &mut tx,
        &json!({"kind":"cleanup","pid":pid,"iid":iid,"output_language":lang}),
        &environment_scope(pid, "preview", Some(iid)),
        &format!("merged/{id}/cleanup"),
        &actor,
        true,
    )
    .await?;
    crate::queue::enqueue(
        &mut tx,
        &json!({"kind":"index","pid":pid,"output_language":lang}),
        &format!("index/{pid}"),
        &format!("merged/{id}/index"),
        &actor,
        true,
    )
    .await?;
    sqlx::query("UPDATE merge_followups SET dispatched_at=now() WHERE review_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(cleanup))
}

async fn schedule(st: &AppState) -> Result<()> {
    st.db.recover_expired().await?;
    let ids=sqlx::query_scalar::<_,String>("SELECT review_id FROM merge_followups WHERE dispatched_at IS NULL ORDER BY confirmed_at LIMIT 20")
        .fetch_all(&st.db.pool).await?;
    for id in ids {
        if let Err(e) = dispatch_merged(&st.db, &id).await {
            warn!(error=%e,"merged follow-ups pending");
        }
    }
    let cfg = st.models.slo.get_config().await?;
    let local=sqlx::query_scalar::<_,Option<i64>>("SELECT min((settings#>>'{slo,check_interval_secs}')::bigint) FROM project_options WHERE pid>0 AND settings#>>'{slo,enabled}'='true'").fetch_one(&st.db.pool).await?;
    st.db
        .schedule_due(
            if local.is_some() {
                15
            } else {
                cfg.check_interval_secs
            },
            cfg.enabled || local.is_some(),
        )
        .await?;
    Ok(())
}

// Only v3 deletion audits qualify. Confirm absence, never delete a workload from a migration record.
async fn reconcile_previews(st: &AppState) -> Result<usize> {
    let rows=sqlx::query_as::<_,(String,String,String)>("SELECT id,namespace,deployment_name FROM releases r WHERE environment='preview'
        AND status='needs_reconciliation' AND EXISTS (SELECT 1 FROM audit_logs WHERE action='preview.destroyed' AND target=r.id)").fetch_all(&st.db.pool).await?;
    let mut count = 0;
    for (id, ns, name) in rows {
        if ns != st.cfg.k8s_preview_namespace || !st.k8s.preview_absent(&ns, &name).await? {
            continue;
        }
        let result=sqlx::query("UPDATE releases SET status='destroyed',updated_at=$2 WHERE id=$1 AND status='needs_reconciliation'
            AND NOT EXISTS(SELECT 1 FROM deployment_ops WHERE namespace=$3 AND deployment_name=$4)")
            .bind(&id).bind(now_iso()).bind(&ns).bind(&name).execute(&st.db.pool).await?;
        if result.rows_affected() == 1 {
            st.db
                .add_audit(
                    "worker",
                    "preview.absence_confirmed",
                    &id,
                    json!({"namespace":ns,"deployment":name}),
                )
                .await;
            count += 1;
        }
    }
    Ok(count)
}
