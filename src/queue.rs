//! Durable FIFO per scope. PostgreSQL owns times, leases, deduplication and scheduling.
use crate::{db::Database, models::new_id};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use sqlx::PgConnection;

const LEASE_SECONDS: i32 = 60;

#[derive(Debug, sqlx::FromRow)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub task: Value,
    pub actor: String,
    pub attempt: i32,
    pub owner: String,
    pub replay_safe: bool,
    pub scope: String,
}

pub async fn enqueue(
    conn: &mut PgConnection,
    task: &Value,
    scope: &str,
    key: &str,
    actor: &str,
    safe: bool,
) -> Result<String> {
    let kind = task["kind"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing job kind"))?;
    // Serialize concurrent producers for this key, including simultaneous redeliveries.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,1))")
        .bind(scope)
        .execute(&mut *conn)
        .await?;
    let id = sqlx::query_scalar(
        "INSERT INTO jobs(id,kind,task,dedup_key,scope,actor,max_attempts,replay_safe)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
        ON CONFLICT (dedup_key) DO UPDATE SET dedup_key=excluded.dedup_key RETURNING id",
    )
    .bind(new_id("job"))
    .bind(kind)
    .bind(task)
    .bind(key)
    .bind(scope)
    .bind(actor)
    .bind(if safe || kind == "review" { 3i32 } else { 1i32 })
    .bind(safe)
    .fetch_one(conn)
    .await?;
    Ok(id)
}
impl Database {
    pub async fn submit(
        &self,
        task: &Value,
        scope: &str,
        key: Option<&str>,
        actor: &str,
        safe: bool,
    ) -> Result<String> {
        let mut tx = self.pool.begin().await?;
        let request = uuid::Uuid::new_v4().to_string();
        let id = enqueue(&mut tx, task, scope, key.unwrap_or(&request), actor, safe).await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn claim(&self, owner: &str) -> Result<Option<Job>> {
        // SKIP LOCKED bypasses competing consumers; the older row test preserves order within a scope.
        Ok(sqlx::query_as("WITH candidate AS (
            SELECT j.seq FROM jobs j WHERE j.state='queued' AND j.available_at<=now()
              AND NOT EXISTS (SELECT 1 FROM jobs older WHERE older.scope=j.scope AND older.seq<j.seq AND older.state IN ('queued','running'))
            ORDER BY j.seq FOR UPDATE OF j SKIP LOCKED LIMIT 1
          ) UPDATE jobs j SET state='running',attempt=attempt+1,owner=$1,
            lease_until=now()+make_interval(secs=>$2::int),updated_at=now()
            FROM candidate c WHERE j.seq=c.seq RETURNING j.id,j.kind,j.task,j.actor,j.attempt,j.owner,j.replay_safe,j.scope")
            .bind(owner).bind(LEASE_SECONDS).fetch_optional(&self.pool).await?)
    }
    pub async fn renew(&self, job: &Job) -> Result<bool> {
        Ok(sqlx::query(
            "UPDATE jobs SET lease_until=now()+make_interval(secs=>$4::int),updated_at=now()
            WHERE id=$1 AND owner=$2 AND attempt=$3 AND state='running' AND lease_until>now()",
        )
        .bind(&job.id)
        .bind(&job.owner)
        .bind(job.attempt)
        .bind(LEASE_SECONDS)
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1)
    }
    pub async fn finish_job(
        &self,
        job: &Job,
        result: Option<Value>,
        error: Option<&str>,
        uncertain: bool,
        retry: bool,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let n = sqlx::query(
            "UPDATE jobs SET state=CASE
               WHEN $6 THEN 'uncertain' WHEN $5::text IS NULL THEN 'succeeded'
               WHEN $7 AND attempt<max_attempts THEN 'queued' ELSE 'failed' END,
            result=$4,last_error=$5,lease_until=NULL,updated_at=now(),
            available_at=now()+make_interval(secs=>least(300,5*attempt*attempt))
            WHERE id=$1 AND owner=$2 AND attempt=$3 AND state='running' AND lease_until>now()",
        )
        .bind(&job.id)
        .bind(&job.owner)
        .bind(job.attempt)
        .bind(result)
        .bind(error)
        .bind(uncertain)
        .bind(retry)
        .execute(&mut *tx)
        .await?;
        ensure!(n.rows_affected() == 1, "stale worker completion");
        if error.is_some() {
            sqlx::query("INSERT INTO audit_logs VALUES($1,$2,'job.error',$3,$4,$5)")
                .bind(new_id("aud"))
                .bind(&job.actor)
                .bind(&job.id)
                .bind(json!({"kind":job.kind,"attempt":job.attempt,"uncertain":uncertain}))
                .bind(crate::models::now_iso())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn job_status(&self, id: &str, actor: &str, admin: bool) -> Result<Option<Value>> {
        Ok(sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'kind',kind,'state',state,'attempt',attempt,
                'result',result,'error',last_error,'created_at',created_at,'updated_at',updated_at)
            FROM jobs WHERE id=$1 AND (actor=$2 OR $3)",
        )
        .bind(id)
        .bind(actor)
        .bind(admin)
        .fetch_optional(&self.pool)
        .await?)
    }
    pub async fn process_heartbeat(&self, id: &str, role: &str) -> Result<()> {
        sqlx::query("INSERT INTO process_heartbeats VALUES($1,$2,now()) ON CONFLICT(id) DO UPDATE SET last_seen=now()")
            .bind(id).bind(role).execute(&self.pool).await?;
        Ok(())
    }
    pub async fn queue_stats(&self) -> Result<Value> {
        self.queue_for(None).await
    }
    pub async fn queue_for(&self, actor: Option<&str>) -> Result<Value> {
        Ok(sqlx::query_scalar("SELECT jsonb_build_object(
            'workers',(SELECT count(*) FROM process_heartbeats WHERE role='worker' AND last_seen>now()-interval '35 seconds'),
            'schedulers',(SELECT count(*) FROM process_heartbeats WHERE role='scheduler' AND last_seen>now()-interval '35 seconds'),
            'queued',count(*) FILTER(WHERE state='queued'),'running',count(*) FILTER(WHERE state='running'),
            'uncertain',count(*) FILTER(WHERE state='uncertain' AND resolution IS NULL),'failed_24h',count(*) FILTER(WHERE state='failed' AND updated_at>now()-interval '24 hours'))
            FROM jobs WHERE state IN ('queued','running','uncertain','failed') AND ($1::text IS NULL OR actor=$1)").bind(actor).fetch_one(&self.pool).await?)
    }
    pub async fn recover_expired(&self) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        let affected = sqlx::query(
            "UPDATE jobs SET state=CASE WHEN NOT replay_safe THEN 'uncertain'
              WHEN attempt>=max_attempts THEN 'failed' ELSE 'queued' END,
            lease_until=NULL,available_at=now(),updated_at=now(),last_error='worker lease expired'
            WHERE state='running' AND lease_until<=now()",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("UPDATE releases r SET status='degraded',updated_at=$1,
          smoke_result=smoke_result || '{\"ok\":false,\"needs_reconciliation\":true}'::jsonb
          WHERE r.status IN ('healthy','live','degraded') AND EXISTS(SELECT 1 FROM deployment_ops o
          WHERE o.namespace=r.namespace AND o.deployment_name=r.deployment_name AND o.expires_at<=now() AND o.kind<>'destroy')")
            .bind(crate::models::now_iso()).execute(&mut *tx).await?;
        sqlx::query("WITH lost AS (DELETE FROM deployment_ops WHERE expires_at<=now() RETURNING operation)
            UPDATE deployment_attempts SET status='uncertain',finished_at=now() WHERE operation IN (SELECT operation FROM lost)")
            .execute(&mut *tx).await?;
        sqlx::query("UPDATE releases r SET status='needs_reconciliation',updated_at=$1 WHERE status='deploying'
            AND NOT EXISTS(SELECT 1 FROM deployment_ops o WHERE o.release_id=r.id)")
            .bind(crate::models::now_iso()).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(affected)
    }

    pub async fn schedule_due(&self, interval: u64, enabled: bool) -> Result<usize> {
        let mut tx = self.pool.begin().await?;
        let due = sqlx::query_scalar::<_, String>(
            "SELECT name FROM schedules WHERE due_at<=now() ORDER BY name FOR UPDATE SKIP LOCKED",
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut enqueued = 0;
        for name in due {
            let slo = name == "slo";
            let seconds = if slo {
                interval.clamp(15, 3600) as i32
            } else {
                600
            };
            let scope = format!("system/{name}");
            let active=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM jobs WHERE scope=$1 AND state IN ('queued','running'))")
                .bind(&scope).fetch_one(&mut *tx).await?;
            if !active && (!slo || enabled) {
                let key = format!("{scope}/{}", uuid::Uuid::new_v4());
                let task = if slo {
                    json!({"kind":"slo","simulate":false})
                } else {
                    json!({"kind":"maintenance"})
                };
                enqueue(&mut tx, &task, &scope, &key, "scheduler", !slo).await?;
                enqueued += 1;
            }
            sqlx::query(
                "UPDATE schedules SET due_at=now()+make_interval(secs=>$2::int) WHERE name=$1",
            )
            .bind(name)
            .bind(seconds)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(enqueued)
    }
    pub async fn housekeeping(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for query in [
            "DELETE FROM inference_calls WHERE created_at<now()-interval '90 days'",
            "DELETE FROM notification_outbox WHERE created_at<now()-interval '30 days' AND state<>'pending'",
            "DELETE FROM ephemeral_state WHERE expires_at<=now()",
            "DELETE FROM process_heartbeats WHERE last_seen<now()-interval '24 hours'",
            "DELETE FROM jobs WHERE state IN ('failed','succeeded') AND updated_at<now()-interval '30 days'",
            "UPDATE mr_reviews SET status='interrupted' WHERE status IN ('running','fixing') AND updated_at::timestamptz < now()-interval '30 minutes'",
            "UPDATE ci_heals SET status='interrupted' WHERE status='running' AND updated_at::timestamptz < now()-interval '30 minutes'",
        ]{sqlx::query(query).execute(&mut *tx).await?;}
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(all(test, feature = "integration"))]
mod tests {
    use super::*;
    use futures_util::future::join_all;
    use sqlx::PgPool;

    #[sqlx::test]
    async fn concurrent_redelivery_has_one_owner_and_scopes_are_fifo(pool: PgPool) -> Result<()> {
        let db = Database { pool };
        let payload = json!({"kind":"index","pid":42});
        let ids = join_all((0..12).map(|_| db.submit(&payload, "a", Some("event"), "qa", true)))
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        assert!(ids.iter().all(|s| s == &ids[0]));
        let second = db.submit(&payload, "a", None, "qa", true).await?;
        let other = db.submit(&payload, "b", None, "qa", true).await?;
        let workers: Vec<_> = (0..12).map(|i| format!("worker-{i}")).collect();
        let jobs = join_all(workers.iter().map(|w| db.claim(w)))
            .await
            .into_iter()
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().any(|j| j.id == other));
        assert!(jobs.iter().any(|j| j.id == ids[0]));
        assert!(db.claim("extra").await?.is_none());
        for job in &jobs {
            assert!(db.renew(job).await?);
            db.finish_job(job, Some(json!({"ok":true})), None, false, false)
                .await?;
            assert!(db.finish_job(job, None, None, false, false).await.is_err());
        }
        assert_eq!(db.claim("next").await?.unwrap().id, second);
        assert!(db.job_status(&ids[0], "another", false).await?.is_none());
        assert_eq!(
            db.job_status(&ids[0], "qa", false).await?.unwrap()["state"],
            "succeeded"
        );
        Ok(())
    }

    #[sqlx::test]
    async fn lost_leases_fence_old_owners_and_never_replay_writes(pool: PgPool) -> Result<()> {
        let db = Database { pool };
        let payload = json!({"kind":"index","pid":1});
        db.submit(&payload, "a", None, "qa", true).await?;
        let deploy = db
            .submit(&json!({"kind":"release"}), "b", None, "qa", false)
            .await?;
        let stale = db.claim("old-a").await?.unwrap();
        db.claim("old-b").await?.unwrap();
        sqlx::query("UPDATE jobs SET lease_until=now()-interval '1 second'")
            .execute(&db.pool)
            .await?;
        assert!(!db.renew(&stale).await?);
        assert_eq!(db.recover_expired().await?, 2);
        let new = db.claim("new").await?.unwrap();
        assert_eq!(new.attempt, 2);
        assert_eq!(new.id, stale.id);
        assert!(db
            .finish_job(&stale, None, None, false, false)
            .await
            .is_err());
        assert!(db.claim("extra").await?.is_none());
        assert_eq!(
            db.job_status(&deploy, "qa", false).await?.unwrap()["state"],
            "uncertain"
        );
        db.finish_job(&new, None, Some("temporary"), false, true)
            .await?;
        assert!(db.claim("early").await?.is_none());
        sqlx::query("UPDATE jobs SET available_at=now() WHERE state='queued'")
            .execute(&db.pool)
            .await?;
        let last = db.claim("third").await?.unwrap();
        db.finish_job(&last, None, Some("failed"), false, true)
            .await?;
        assert_eq!(
            db.job_status(&stale.id, "qa", false).await?.unwrap()["state"],
            "failed"
        );
        Ok(())
    }
    #[sqlx::test]
    async fn lost_fix_is_reconciled_only_for_the_locked_attempt(pool: PgPool) -> Result<()> {
        let db = Database { pool };
        for id in ["current", "replaced", "legacy"] {
            let task = json!({"kind":"fix","id":id,"resolve":false});
            let job = db.submit(&task, id, None, "qa", false).await?;
            let decision = match id {
                "replaced" => json!({"active_job":"other"}),
                "legacy" => json!({}),
                _ => json!({"active_job":job}),
            };
            sqlx::query("INSERT INTO mr_reviews(id,gitlab_project_id,mr_iid,title,status,decision,created_at,updated_at)
                VALUES($1,100,1,'Test','fixing',$2,now()::text,now()::text)")
                .bind(id).bind(decision).execute(&db.pool).await?;
            assert_eq!(db.claim("lost").await?.unwrap().id, job);
        }
        sqlx::query("UPDATE jobs SET lease_until=now()-interval '1 second' WHERE state='running'")
            .execute(&db.pool)
            .await?;
        assert_eq!(db.recover_expired().await?, 3);
        assert_eq!(db.queue_for(Some("qa")).await?["uncertain"], 3);
        assert_eq!(db.queue_for(Some("developer")).await?["uncertain"], 0);
        let rows =
            sqlx::query_as::<_, (String, String)>("SELECT id,status FROM mr_reviews ORDER BY id")
                .fetch_all(&db.pool)
                .await?;
        assert_eq!(
            rows,
            vec![
                ("current".into(), "interrupted".into()),
                ("legacy".into(), "interrupted".into()),
                ("replaced".into(), "fixing".into())
            ]
        );
        sqlx::query("UPDATE jobs SET resolution=jsonb_build_object('action','not_applied') WHERE state='uncertain'")
            .execute(&db.pool).await?;
        assert_eq!(db.queue_stats().await?["uncertain"], 0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM mr_reviews WHERE status='interrupted'"
            )
            .fetch_one(&db.pool)
            .await?,
            2
        );
        Ok(())
    }

    #[sqlx::test]
    async fn scheduler_failover_does_not_duplicate_ticks(pool: PgPool) -> Result<()> {
        let db = Database { pool };
        let (a, b) = tokio::try_join!(db.schedule_due(60, true), db.schedule_due(60, true))?;
        assert_eq!(a + b, 2);
        sqlx::query("UPDATE schedules SET due_at=now()")
            .execute(&db.pool)
            .await?;
        assert_eq!(db.schedule_due(60, true).await?, 0);
        assert_eq!(db.queue_stats().await?["queued"], 2);
        for _ in 0..2 {
            let j = db.claim("runner").await?.unwrap();
            serde_json::from_value::<crate::jobs::Task>(j.task.clone())?;
            db.finish_job(&j, Some(json!({})), None, false, false)
                .await?;
        }
        sqlx::query("UPDATE schedules SET due_at=now() WHERE name='slo'")
            .execute(&db.pool)
            .await?;
        assert_eq!(db.schedule_due(60, true).await?, 1);
        db.housekeeping().await?;
        Ok(())
    }
}
