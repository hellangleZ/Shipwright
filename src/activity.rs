//! Per-execution settings and safe progress markers, shared by tools and model adapters.
use crate::{
    db::Database,
    inference::{Catalog, Choices, Role, Target},
    models::PolicyConfig,
    slo_watchdog::SloConfig,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{types::Json, PgPool};
use std::{collections::BTreeMap, time::Instant};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub policy: Option<PolicyConfig>,
    pub slo: Option<SloConfig>,
    pub models: Choices,
    pub prompts: BTreeMap<Role, String>,
    pub fallback: Choices,
    pub rates: BTreeMap<String, [f64; 2]>,
}
pub async fn read(db: &Database, pid: i64) -> Result<(i64, Options)> {
    Ok(sqlx::query_as::<_, (i64, Json<Options>)>(
        "SELECT revision,settings FROM project_options WHERE pid=$1",
    )
    .bind(pid)
    .fetch_optional(&db.pool)
    .await?
    .map(|(r, v)| (r, v.0))
    .unwrap_or_default())
}
pub async fn effective(db: &Database, pid: i64) -> Result<Options> {
    let mut base = read(db, 0).await?.1;
    if pid > 0 {
        let local = read(db, pid).await?.1;
        base.models = local.models;
        base.policy = local.policy;
        base.slo = local.slo;
        base.prompts.extend(local.prompts);
        // Sending repository data to a second service requires explicit repository opt-in.
        base.fallback = local.fallback;
    }
    Ok(base)
}

pub struct Activity {
    pub pool: PgPool,
    pub job: Option<String>,
    pub purpose: &'static str,
    pub attempt: i32,
    pub pid: i64,
    pub options: Options,
    pub backups: BTreeMap<Role, Target>,
}
tokio::task_local! {pub static CURRENT: Activity;}
impl Activity {
    pub async fn new(
        db: &Database,
        catalog: &Catalog,
        pid: i64,
        job: Option<String>,
        attempt: i32,
    ) -> Result<Self> {
        let options = effective(db, pid).await?;
        let mut backups = BTreeMap::new();
        for role in options.fallback.keys() {
            let config = catalog.resolve(&options.fallback)?;
            backups.insert(
                *role,
                if *role == Role::Review {
                    config.review
                } else {
                    config.coding
                },
            );
        }
        Ok(Self {
            pool: db.pool.clone(),
            pid,
            purpose: if job.is_some() { "task" } else { "retrieval" },
            job,
            attempt,
            options,
            backups,
        })
    }
}
pub fn job_id() -> Option<String> {
    CURRENT.try_with(|c| c.job.clone()).ok().flatten()
}
pub fn policy() -> Option<PolicyConfig> {
    CURRENT
        .try_with(|c| c.options.policy.clone())
        .ok()
        .flatten()
}
pub fn models() -> Choices {
    CURRENT
        .try_with(|c| c.options.models.clone())
        .unwrap_or_default()
}
pub fn fallback(role: Role) -> Option<Target> {
    CURRENT
        .try_with(|c| c.backups.get(&role).cloned())
        .ok()
        .flatten()
}
pub fn prompt(role: Role) -> String {
    CURRENT
        .try_with(|c| c.options.prompts.get(&role).cloned())
        .ok()
        .flatten()
        .unwrap_or_default()
}
pub async fn event(category: &str, message: &str) {
    let Ok((pool, Some(job), attempt)) =
        CURRENT.try_with(|c| (c.pool.clone(), c.job.clone(), c.attempt))
    else {
        return;
    };
    if let Err(e) = sqlx::query(
        "INSERT INTO job_events(job_id,attempt,category,message)
        SELECT id,$2,$3,$4 FROM jobs WHERE id=$1 AND state='running' AND attempt=$2",
    )
    .bind(job)
    .bind(attempt)
    .bind(category)
    .bind(message.chars().take(350).collect::<String>())
    .execute(&pool)
    .await
    {
        tracing::warn!(error=%e,"progress event unavailable");
    }
}
pub async fn record(
    target: &Target,
    role: Role,
    proto: &str,
    start: Instant,
    ok: bool,
    usage: &Value,
) {
    record_requests(target, role, proto, start, ok, usage, 1).await
}
pub async fn record_requests(
    target: &Target,
    role: Role,
    proto: &str,
    start: Instant,
    ok: bool,
    usage: &Value,
    requests: i32,
) {
    let Ok((pool, job, pid, purpose, rate)) = CURRENT.try_with(|c| {
        (
            c.pool.clone(),
            c.job.clone(),
            c.pid,
            c.purpose,
            c.options
                .rates
                .get(&format!(
                    "{}/{}",
                    target.choice.provider, target.choice.model
                ))
                .copied(),
        )
    }) else {
        return;
    };
    let input = usage["input_tokens"]
        .as_i64()
        .or_else(|| usage["prompt_tokens"].as_i64());
    let output = usage["output_tokens"]
        .as_i64()
        .or_else(|| usage["completion_tokens"].as_i64());
    let cached = usage["cache_read_input_tokens"]
        .as_i64()
        .or_else(|| usage["input_tokens_details"]["cached_tokens"].as_i64())
        .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_i64());
    let cost = match (rate, input, output) {
        (Some([a, b]), Some(x), Some(y)) => Some((a * x as f64 + b * y as f64) / 1e6),
        _ => None,
    };
    let role = serde_json::to_value(role).unwrap_or_default();
    if let Err(e)=sqlx::query("INSERT INTO inference_calls(job_id,pid,role,provider,model,protocol,ok,latency_ms,input_tokens,output_tokens,cached_tokens,estimated_usd,purpose,requests) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::double precision,$13,$14)")
    .bind(job).bind(pid).bind(role.as_str().unwrap_or("unknown")).bind(&target.choice.provider)
    .bind(&target.choice.model).bind(proto).bind(ok).bind(start.elapsed().as_millis() as i64).bind(input).bind(output).bind(cached).bind(cost).bind(purpose).bind(requests)
    .execute(&pool).await { tracing::warn!(error=%e,"model metric unavailable"); }
}
