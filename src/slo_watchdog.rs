use crate::models::ReleaseRecord;
use futures_util::{stream, StreamExt};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::Value;

use crate::db::Database;
use crate::deployer::CdDeployerService;
use crate::enterprise::EnterpriseService;
use crate::k8s::K8sClient;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SloConfig {
    pub enabled: bool,
    #[serde(default)]
    pub prometheus_url: String,
    #[serde(default = "default_interval")]
    pub check_interval_secs: u64,
    #[serde(default = "default_err_thresh")]
    pub error_rate_threshold_pct: f64,
    #[serde(default = "default_p99_thresh")]
    pub p99_latency_ms_threshold: f64,
    #[serde(default = "default_breaches")]
    pub consecutive_breaches_to_rollback: i64,
    #[serde(default = "default_true")]
    pub auto_rollback_enabled: bool,
}

fn default_interval() -> u64 {
    60
}
fn default_err_thresh() -> f64 {
    5.0
}
fn default_p99_thresh() -> f64 {
    800.0
}
fn default_breaches() -> i64 {
    2
}
fn default_true() -> bool {
    true
}

impl SloConfig {
    pub fn valid(&self) -> bool {
        (15..=3600).contains(&self.check_interval_secs)
            && (0.0..=100.0).contains(&self.error_rate_threshold_pct)
            && self.p99_latency_ms_threshold > 0.
            && self.consecutive_breaches_to_rollback > 0
    }
}
impl Default for SloConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            prometheus_url: String::new(),
            check_interval_secs: 60,
            error_rate_threshold_pct: 5.0,
            p99_latency_ms_threshold: 800.0,
            consecutive_breaches_to_rollback: 2,
            auto_rollback_enabled: true,
        }
    }
}

pub struct SloWatchdogService {
    db: Arc<Database>,
    k8s: Arc<K8sClient>,
    deployer: Arc<CdDeployerService>,
    http: Client,
}

impl SloWatchdogService {
    pub fn new(
        db: Arc<Database>,
        k8s: Arc<K8sClient>,
        deployer: Arc<CdDeployerService>,
        _enterprise: Arc<EnterpriseService>,
    ) -> Self {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .expect("slo http client");
        Self {
            db,
            k8s,
            deployer,
            http,
        }
    }

    pub async fn get_config(&self) -> Result<SloConfig> {
        Ok(self
            .db
            .get_setting_json("slo_cfg")
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    pub async fn save_config(&self, cfg: SloConfig) -> Result<SloConfig> {
        anyhow::ensure!(cfg.valid(), "invalid SLO thresholds");
        self.db
            .set_setting_json("slo_cfg", &serde_json::to_value(&cfg)?)
            .await?;
        sqlx::query("UPDATE schedules SET due_at=now() WHERE name='slo'")
            .execute(&self.db.pool)
            .await?;
        Ok(cfg)
    }
    async fn prom(&self, base: &str, query: String) -> Option<f64> {
        let result: Value = self
            .http
            .get(format!("{}/api/v1/query", base.trim_end_matches('/')))
            .query(&[("query", query)])
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        result["data"]["result"][0]["value"][1]
            .as_str()?
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.)
    }
    async fn metrics(
        &self,
        base: &str,
        r: &ReleaseRecord,
    ) -> (Option<i64>, Option<f64>, Option<f64>) {
        if base.is_empty() {
            return (None, None, None);
        }
        let labels = format!(
            "namespace=\"{}\",app=\"{}\"",
            r.namespace, r.deployment_name
        );
        let total = format!("sum(increase(http_requests_total{{{labels}}}[5m]))");
        let hist = format!("sum(increase(http_request_duration_seconds_count{{{labels}}}[5m]))");
        let (n,h,err,lat)=tokio::join!(self.prom(base,total.clone()),self.prom(base,hist),
          self.prom(base,format!("100 * sum(increase(http_requests_total{{{labels},status=~\"5..\"}}[5m])) / {total}")),
          self.prom(base,format!("1000 * histogram_quantile(0.99, sum by (le) (rate(http_request_duration_seconds_bucket{{{labels}}}[5m])))")));
        (
            h.or(n).map(|x| x as i64),
            err.filter(|_| n.unwrap_or_default() >= 100.),
            lat.filter(|_| h.unwrap_or_default() >= 100.),
        )
    }

    /// Only the durable scheduler dispatches real automatic evaluations.
    #[cfg(feature = "integration")]
    #[allow(dead_code)]
    pub async fn evaluate_all(&self, simulate: bool) -> Result<Vec<Value>> {
        self.evaluate_due(simulate, true).await
    }

    async fn for_pid(&self, pid: i64) -> Result<SloConfig> {
        match crate::activity::read(&self.db, pid).await?.1.slo {
            Some(c) => Ok(c),
            None => self.get_config().await,
        }
    }
    pub async fn evaluate_due(&self, simulate: bool, scheduled: bool) -> Result<Vec<Value>> {
        if !simulate && !self.k8s.is_in_cluster() {
            return Ok(vec![]);
        }
        let targets = self
            .db
            .current_releases(None, None, false)
            .await?
            .into_iter()
            .filter(|r| r.environment != "preview");
        let results=stream::iter(targets).map(|r|async move{
            let cfg=self.for_pid(r.gitlab_project_id).await?;
            if !simulate && !cfg.enabled{return Ok(None)}
            if scheduled && !simulate && (r.smoke_result["needs_reconciliation"]==true ||
                sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM slo_counters WHERE release_id=$1 AND policy=$2
                AND sampled_at>now()-make_interval(secs=>$3::int))").bind(&r.id).bind(serde_json::to_value(&cfg)?)
                .bind(cfg.check_interval_secs as i32).fetch_one(&self.db.pool).await?) {return Ok(None)}
            self.evaluate_one(r,&cfg,simulate,scheduled).await.map(Some)
        }).buffer_unordered(8);
        let rows =
            tokio::time::timeout(Duration::from_secs(420), results.collect::<Vec<_>>()).await?;
        Ok(rows
            .into_iter()
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    }
    async fn evaluate_one(
        &self,
        r: ReleaseRecord,
        cfg: &SloConfig,
        simulate: bool,
        scheduled: bool,
    ) -> Result<Value> {
        if simulate {
            return Ok(
                json!({"release_id":r.id,"environment":r.environment,"deployment_name":r.deployment_name,
                "action_taken":"simulated","error_rate_pct":100,"breached":true,"detail":crate::language::t("仅演练，不累计异常次数，不执行回滚","Simulation only. No counters or rollbacks.")}),
            );
        }
        let (_, hp) = self.deployer.probe_config(&r).await?;
        let url = format!(
            "http://{}.{}.svc.cluster.local{}",
            r.service_name, r.namespace, hp
        );
        let probes = async {
            let mut failed = 0;
            let mut max_ms = 0.0f64;
            for _ in 0..5 {
                let t = Instant::now();
                if !self
                    .http
                    .get(&url)
                    .send()
                    .await
                    .is_ok_and(|resp| resp.status().is_success())
                {
                    failed += 1;
                }
                max_ms = max_ms.max(t.elapsed().as_secs_f64() * 1000.);
            }
            (failed, max_ms)
        };
        let ((failures, max_ms), (samples, prom, p99)) =
            tokio::join!(probes, self.metrics(&cfg.prometheus_url, &r));
        let error = prom.unwrap_or(failures as f64 * 20.);
        // Require a majority of failed probes for the synthetic fallback. Never call the max a P99.
        let breached = (error > cfg.error_rate_threshold_pct && (prom.is_some() || failures >= 3))
            || p99.is_some_and(|n| n > cfg.p99_latency_ms_threshold);
        if !scheduled {
            return Ok(
                json!({"release_id":r.id,"deployment_name":r.deployment_name,"environment":r.environment,
              "action_taken":"probe_only","breached":breached,"error_rate_pct":error,"failed_probes":failures,
              "probe_max_ms":max_ms,"p99_latency_ms":p99,"request_samples":samples}),
            );
        }
        let mut tx = self.db.pool.begin().await?;
        let active=sqlx::query("SELECT 1 FROM releases WHERE id=$1 AND updated_at=$2 AND status IN ('live','healthy','degraded')
            AND NOT EXISTS(SELECT 1 FROM deployment_ops WHERE namespace=$3 AND deployment_name=$4) FOR UPDATE")
            .bind(&r.id).bind(&r.updated_at).bind(&r.namespace).bind(&r.deployment_name).fetch_optional(&mut *tx).await?;
        if active.is_none() {
            return Ok(json!({"release_id":r.id,"action_taken":"stale_probe"}));
        }
        let policy = serde_json::to_value(cfg)?;
        let recovered=!breached && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM slo_counters WHERE release_id=$1 AND breaches>0 AND policy=$2)").bind(&r.id).bind(&policy).fetch_one(&mut *tx).await?;
        let count: Option<i64> = sqlx::query_scalar(
            "INSERT INTO slo_counters(release_id,policy,breaches) VALUES($1,$2,$3)
            ON CONFLICT(release_id) DO UPDATE SET breaches=CASE WHEN excluded.breaches=0 THEN 0
            WHEN slo_counters.policy<>excluded.policy THEN 1 ELSE slo_counters.breaches+1 END,
            policy=excluded.policy,sampled_at=now()
            WHERE slo_counters.policy<>excluded.policy OR slo_counters.sampled_at<=now()-make_interval(secs=>$4::int) RETURNING breaches",
        )
        .bind(&r.id)
        .bind(&policy)
        .bind(i64::from(breached))
        .bind(cfg.check_interval_secs as i32)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(count) = count else {
            return Ok(json!({"release_id":r.id,"action_taken":"already_sampled"}));
        };
        tx.commit().await?;
        let mut detail=format!("probe failures {failures}/5, max {max_ms:.1}ms, request samples {samples:?}, P99 {p99:?}");
        let mut action = if breached {
            "breach_detected"
        } else if recovered {
            "recovered"
        } else {
            "ok"
        };
        if breached
            && cfg.auto_rollback_enabled
            && count >= cfg.consecutive_breaches_to_rollback
            && r.smoke_result["canary"]["active"] != true
            && serde_json::to_value(self.for_pid(r.gitlab_project_id).await?)? == policy
        {
            let reason = format!("SLO {} consecutive breaches: {detail}", count);
            // Confirm the live workload identity even when the health endpoint is unhealthy.
            let live = self
                .k8s
                .wait_deployment_ready(&r.namespace, &r.deployment_name, 2)
                .await;
            let same = live["commit_sha"]
                .as_str()
                .is_some_and(|sha| sha == r.commit_sha);
            if !same {
                action = "rollback_skipped";
                detail.push_str(" / live revision unconfirmed");
            } else {
                match self
                    .deployer
                    .rollback_release(&r.id, &reason, "slo-watchdog", None)
                    .await
                {
                    Ok(_) => {
                        action = "auto_rolled_back";
                    }
                    Err(e) => {
                        action = "rollback_failed";
                        detail.push_str(&format!(" / {e}"));
                    }
                }
            }
        }
        self.db
            .record_slo_snapshot(
                &r.id,
                r.gitlab_project_id,
                &r.environment,
                &r.deployment_name,
                error,
                p99,
                max_ms,
                samples,
                prom,
                breached,
                count,
                action,
                &detail,
            )
            .await
    }
}
