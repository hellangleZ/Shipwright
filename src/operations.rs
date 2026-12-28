use crate::{
    activity::{self, Options},
    err,
    inference::Role,
    models::{new_id, now_iso},
    require_auth, ApiResult, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    sync::watch,
    time::{sleep, Duration},
};

type Error = (StatusCode, Json<Value>);
fn db_err(e: impl Into<anyhow::Error>) -> Error {
    crate::db_err(e.into())
}
fn bad(message: &str) -> Error {
    err(StatusCode::BAD_REQUEST, message)
}
async fn admin(st: &AppState, h: &HeaderMap) -> Result<String, Error> {
    let u = require_auth(st, h).await?;
    if u.role != "admin" && !u.permissions.iter().any(|s| s == "*") {
        return Err(err(StatusCode::FORBIDDEN, "Administrator required"));
    }
    Ok(u.email)
}
#[derive(Deserialize, Default)]
pub struct Filter {
    state: Option<String>,
    purpose: Option<String>,
    pid: Option<i64>,
    before: Option<i64>,
    q: Option<String>,
    days: Option<i32>,
    after: Option<i64>,
}
pub async fn jobs(
    State(st): State<AppState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> ApiResult<Value> {
    let u = require_auth(&st, &h).await?;
    let is_admin = u.role == "admin" || u.permissions.iter().any(|s| s == "*");
    let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',j.id,'seq',j.seq,'kind',kind,'state',state,'scope',scope,'actor',actor,
        'attempt',attempt,'max_attempts',max_attempts,'safe',replay_safe,'error',last_error,'resolution',resolution,'lang',task->>'output_language',
        'created_at',created_at,'updated_at',updated_at,'retry_of',retry_of,'retried_as',(SELECT id FROM jobs j2 WHERE j2.retry_of=j.id))
        FROM jobs j WHERE (actor=$1 OR $2) AND ($3='' OR (state=$3 AND ($3<>'uncertain' OR resolution IS NULL)) OR ($3='resolved' AND resolution IS NOT NULL)
        OR ($3='recent_failed' AND state='failed' AND updated_at>now()-interval '24 hours'))
        AND ($4='' OR split_part(scope,'/',2)=$4) AND seq<$5 AND ($6='' OR position(lower($6) in lower(id||' '||kind||' '||actor||' '||scope))>0)
        AND ($7::int IS NULL OR updated_at>=now()-make_interval(days=>$7))
        ORDER BY j.seq DESC LIMIT 50").bind(&u.email).bind(is_admin).bind(f.state.unwrap_or_default()).bind(f.pid.map(|p|p.to_string()).unwrap_or_default()).bind(f.before.unwrap_or(i64::MAX)).bind(f.q.unwrap_or_default()).bind(f.days.map(|d|d.clamp(1,90))).fetch_all(&st.db.pool).await.map_err(db_err)?;
    Ok(Json(json!({"items":items,"admin":is_admin})))
}
pub async fn events(
    State(st): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(f): Query<Filter>,
) -> ApiResult<Value> {
    let u = require_auth(&st, &h).await?;
    let state =
        sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE id=$1 AND (actor=$2 OR $3)")
            .bind(&id)
            .bind(&u.email)
            .bind(u.role == "admin" || u.permissions.iter().any(|p| p == "*"))
            .fetch_optional(&st.db.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "Job unavailable"))?;
    let items = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(e) FROM job_events e WHERE job_id=$1 AND seq>$2 ORDER BY seq LIMIT 250",
    )
    .bind(&id)
    .bind(f.after.unwrap_or(0))
    .fetch_all(&st.db.pool)
    .await
    .map_err(db_err)?;
    Ok(Json(json!({"items":items,"state":state})))
}
#[derive(Deserialize)]
pub struct Action {
    action: String,
    note: String,
}
pub async fn act(
    State(st): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Action>,
) -> ApiResult<Value> {
    let actor = admin(&st, &h).await?;
    let note = a.note.trim();
    if note.is_empty() || note.chars().count() > 600 {
        return Err(bad("Provide a reason (1–600 characters)"));
    }
    let mut tx = st.db.pool.begin().await.map_err(db_err)?;
    let reason = json!({"actor":actor,"note":note,"action":a.action,"at":now_iso()});
    let conflict = || {
        err(
            StatusCode::CONFLICT,
            "Job is no longer eligible for this action",
        )
    };
    let receipt=match a.action.as_str(){
        "retry"=>{
            let child=new_id("job");
            sqlx::query_scalar::<_,String>("INSERT INTO jobs(id,kind,task,dedup_key,scope,actor,max_attempts,replay_safe,retry_of)
                SELECT $2,kind,task,$2,scope,$3,max_attempts,true,id FROM jobs WHERE id=$1 AND replay_safe AND state='failed'
                AND kind IN ('index','diagnose','pipeline','cleanup','delivery','slo','maintenance')
                ON CONFLICT(retry_of) DO NOTHING RETURNING id")
            .bind(&id).bind(child).bind(&actor).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?
        }
        "confirmed"|"not_applied"=>{
            sqlx::query_scalar::<_,String>("UPDATE jobs SET resolution=$2,updated_at=now() WHERE state='uncertain' AND id=$1 AND resolution IS NULL RETURNING id")
            .bind(&id).bind(&reason).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?
        }
        _=>return Err(bad("Unknown action"))
    };
    sqlx::query("INSERT INTO audit_logs VALUES($1,$2,$3,$4,$5,$6)")
        .bind(new_id("aud"))
        .bind(actor)
        .bind(format!("job.{}", a.action))
        .bind(&id)
        .bind(json!({"decision":reason,"receipt":receipt}))
        .bind(now_iso())
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(Json(json!({"id":receipt})))
}
pub async fn usage(
    State(st): State<AppState>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> ApiResult<Value> {
    admin(&st, &h).await?;
    let days = f.days.unwrap_or(7).clamp(1, 90);
    let purpose = f.purpose.as_deref().unwrap_or("business");
    let items=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('purpose',purpose,'requests',sum(requests),'model',model,'role',role,'provider',provider,'protocol',protocol,'calls',count(*),
      'failed',count(*) FILTER(WHERE NOT ok),'p95',round(percentile_cont(0.95) WITHIN GROUP(ORDER BY latency_ms)),'input',sum(input_tokens),'output',sum(output_tokens),
      'cached',sum(cached_tokens),'usd',sum(estimated_usd),'priced',count(estimated_usd))
      FROM inference_calls WHERE created_at>=now()-make_interval(days=>$1) AND ($2::bigint IS NULL OR pid=$2)
      AND (purpose=$3 OR ($3='business' AND purpose IN ('task','retrieval')) OR ($3='system' AND purpose IN ('health','test')) OR $3='all')
      GROUP BY purpose,role,provider,model,protocol ORDER BY count(*) DESC").bind(days).bind(f.pid).bind(purpose).fetch_all(&st.db.pool).await.map_err(db_err)?;
    Ok(Json(json!({"items":items,"days":days})))
}
async fn option_view(st: &AppState, pid: i64) -> ApiResult<Value> {
    if pid != 0
        && st
            .db
            .get_repository_by_gitlab_id(pid)
            .await
            .map_err(db_err)?
            .is_none()
    {
        return Err(bad("Unknown repository"));
    }
    let (revision, options) = activity::read(&st.db, pid).await.map_err(db_err)?;
    let global = activity::read(&st.db, 0).await.map_err(db_err)?.1;
    let policy = st.db.get_policy().await.map_err(db_err)?;
    let slo = st.models.slo.get_config().await.map_err(db_err)?;
    Ok(Json(
        json!({"revision":revision,"settings":options,"policy":policy,"slo":slo,"global_prompts":global.prompts}),
    ))
}
pub async fn get_options(
    State(st): State<AppState>,
    h: HeaderMap,
    Path(pid): Path<i64>,
) -> ApiResult<Value> {
    admin(&st, &h).await?;
    option_view(&st, pid).await
}
#[derive(Deserialize)]
pub struct Edit {
    revision: i64,
    settings: Options,
}
pub async fn save_options(
    State(st): State<AppState>,
    h: HeaderMap,
    Path(pid): Path<i64>,
    Json(edit): Json<Edit>,
) -> ApiResult<Value> {
    let actor = admin(&st, &h).await?;
    let o = edit.settings;
    if pid == 0
        && (o.policy.is_some() || o.slo.is_some() || !o.models.is_empty() || !o.fallback.is_empty())
    {
        return Err(bad("Global controls live in Models, Policy and SLO"));
    }
    if pid != 0
        && (!o.rates.is_empty()
            || st
                .db
                .get_repository_by_gitlab_id(pid)
                .await
                .map_err(db_err)?
                .is_none())
    {
        return Err(bad("Invalid repository settings"));
    }
    if let Some(p) = &o.policy {
        if ![p.auto_deploy_min_confidence, p.human_approval_threshold]
            .iter()
            .all(|x| (0.0..=1.0).contains(x))
        {
            return Err(bad("Policy thresholds must be 0–1"));
        }
    }
    if let Some(s) = &o.slo {
        if !s.valid() {
            return Err(bad("Invalid SLO settings"));
        }
    }
    if o.prompts
        .iter()
        .any(|(k, v)| !matches!(k, Role::Review | Role::Coding) || v.chars().count() > 6000)
        || o.fallback
            .keys()
            .any(|k| !matches!(k, Role::Review | Role::Coding))
        || o.rates.iter().any(|(k, v)| {
            k.len() > 310 || !k.contains('/') || v.iter().any(|x| !(0.0..=1000000.).contains(x))
        })
    {
        return Err(bad("Invalid prompt, standby or pricing"));
    }
    for choices in [&o.models, &o.fallback] {
        st.catalog
            .resolve(choices)
            .map_err(|e| bad(&e.to_string()))?;
    }
    let mut active = crate::inference::Stored::read(&st.db)
        .await
        .map_err(db_err)?;
    active.overrides.extend(o.models.clone());
    let resolved = st
        .catalog
        .resolve(&active.overrides)
        .map_err(|e| bad(&e.to_string()))?;
    for (role, c) in &o.fallback {
        if &c.provider
            == (if *role == Role::Review {
                &resolved.review.choice.provider
            } else {
                &resolved.coding.choice.provider
            })
        {
            return Err(bad("Choose a different standby provider"));
        }
    }
    let mut tx = st.db.pool.begin().await.map_err(db_err)?;
    let slo_changed:bool=sqlx::query_scalar("SELECT coalesce((SELECT settings->'slo' FROM project_options WHERE pid=$1),'null'::jsonb) IS DISTINCT FROM $2::jsonb")
        .bind(pid).bind(sqlx::types::Json(&o.slo)).fetch_one(&mut *tx).await.map_err(db_err)?;
    let rev=sqlx::query_scalar::<_,i64>("INSERT INTO project_options(pid,revision,settings,editor) VALUES($1,1,$2,$3)
        ON CONFLICT(pid) DO UPDATE SET revision=project_options.revision+1,settings=$2,editor=$3,updated_at=now() WHERE project_options.revision=$4 RETURNING revision")
    .bind(pid).bind(sqlx::types::Json(&o)).bind(&actor).bind(edit.revision).fetch_optional(&mut *tx).await.map_err(db_err)?;
    if rev != edit.revision.checked_add(1) || rev.is_none() {
        return Err(err(
            StatusCode::CONFLICT,
            "Settings changed. Reload and retry.",
        ));
    }
    if slo_changed {
        sqlx::query("UPDATE schedules SET due_at=now() WHERE name='slo'")
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    sqlx::query("INSERT INTO audit_logs VALUES($1,$2,'options.updated',$3,$4,$5)").bind(new_id("aud")).bind(actor).bind(pid.to_string()).bind(json!({"revision":rev,"models":o.models.keys().collect::<Vec<_>>(),"fallback":o.fallback.keys().collect::<Vec<_>>() })).bind(now_iso()).execute(&mut *tx).await.map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    option_view(&st, pid).await
}

// Claim once before contacting the bot. An indeterminate send isn't replayed blindly.
pub async fn deliver(st: AppState, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! { _=stop.changed()=>break,_=sleep(Duration::from_millis(900))=>{} }
        if let Err(e) = drain(&st).await {
            tracing::warn!(error=%e,"notification dispatch unavailable")
        }
    }
}
async fn drain(st: &AppState) -> anyhow::Result<()> {
    sqlx::query("UPDATE notification_outbox SET state='uncertain' WHERE state='sending' AND attempted_at<now()-interval '5 minutes'").execute(&st.db.pool).await?;
    let Some((id,kind,summary,level,path))=sqlx::query_as::<_,(String,String,String,String,String)>("UPDATE notification_outbox SET state='sending',attempted_at=now() WHERE id=(SELECT id FROM notification_outbox WHERE state='pending' ORDER BY created_at FOR UPDATE SKIP LOCKED LIMIT 1) RETURNING id,channel,summary,level,path").fetch_optional(&st.db.pool).await? else{return Ok(())};
    let status = match st
        .enterprise
        .notify_feishu(
            &kind,
            &format!("Shipwright · {kind}"),
            &level,
            &summary,
            &path,
        )
        .await
    {
        Ok(v) if v["skipped"] == true => "skipped",
        Ok(_) => "sent",
        Err(_) => "failed",
    };
    sqlx::query("UPDATE notification_outbox SET state=$2 WHERE id=$1")
        .bind(&id)
        .bind(status)
        .execute(&st.db.pool)
        .await?;
    if status != "skipped" {
        st.db
            .add_audit(
                "worker",
                &format!("feishu.{status}"),
                &id,
                json!({"event":kind}),
            )
            .await;
    }
    Ok(())
}
