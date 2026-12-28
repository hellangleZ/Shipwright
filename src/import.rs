//! Offline, one-way v3 snapshot import. Never open or create SQLite in serving roles.
use crate::db::Database;
use anyhow::{ensure, Context, Result};
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::Path;

const TABLES: &[&str] = &[
    "repositories",
    "mr_reviews",
    "ci_heals",
    "delivery_memory",
    "policy_settings",
    "audit_logs",
    "enterprise_users",
    "repo_rbac_bindings",
    "git_providers",
    "slo_snapshots",
    "sandbox_jobs",
    "releases",
];

fn row_value(row: &rusqlite::Row<'_>, names: &[String]) -> Result<Value> {
    let mut record = json!({});
    for (idx, name) in names.iter().enumerate() {
        let mut key = name.as_str();
        let value = match row.get_ref(idx)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n)
                if name.starts_with("can_")
                    || matches!(key, "verified" | "enabled" | "is_active" | "breached") =>
            {
                ensure!((0..=1).contains(&n), "invalid boolean in {key}");
                json!(n != 0)
            }
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(n) => json!(n),
            ValueRef::Text(v) if name.ends_with("_json") => {
                if key != "value_json" {
                    key = key.trim_end_matches("_json");
                }
                serde_json::from_slice(v).with_context(|| format!("malformed JSON in {name}"))?
            }
            ValueRef::Text(v) => json!(std::str::from_utf8(v)?),
            ValueRef::Blob(_) => anyhow::bail!("unexpected binary field {key}"),
        };
        record[key] = value;
    }
    Ok(record)
}

pub async fn sqlite(db: &Database, path: &Path, dry_run: bool) -> Result<Value> {
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.execute_batch("PRAGMA query_only=ON; BEGIN;")?;
    let integrity: String = source.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    ensure!(integrity == "ok", "SQLite quick_check failed");
    let mut tx = db.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(739942291)")
        .execute(&mut *tx)
        .await?;
    let mut counts = json!({});
    for table in TABLES
        .iter()
        .copied()
        .chain(["imported_sources", "jobs", "process_heartbeats"])
    {
        // Identifiers come only from the literal list above.
        sqlx::query(&format!(
            "LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE NOWAIT"
        ))
        .execute(&mut *tx)
        .await?;
        ensure!(
            sqlx::query_scalar::<_, bool>(&format!("SELECT NOT EXISTS(SELECT 1 FROM {table})"))
                .fetch_one(&mut *tx)
                .await?,
            "import requires empty offline target ({table})"
        );
    }
    sqlx::query("CREATE TEMP TABLE legacy_releases (LIKE releases) ON COMMIT DROP")
        .execute(&mut *tx)
        .await?;
    for &table in TABLES {
        let dest = if table == "releases" {
            "legacy_releases"
        } else {
            table
        };
        let mut stmt = source.prepare(&format!("SELECT * FROM {table}"))?;
        let names: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
        let mut rows = stmt.query([])?;
        let mut total = 0u64;
        loop {
            let mut batch = Vec::new();
            while batch.len() < 128 {
                let Some(row) = rows.next()? else { break };
                batch.push(row_value(row, &names).with_context(|| {
                    format!("read {table}, row {}", total + batch.len() as u64 + 1)
                })?);
            }
            if batch.is_empty() {
                break;
            }
            let result = sqlx::query(&format!(
                "INSERT INTO {dest} SELECT * FROM jsonb_populate_recordset(NULL::{dest},$1)"
            ))
            .bind(sqlx::types::Json(&batch))
            .execute(&mut *tx)
            .await
            .with_context(|| format!("load {table}"))?;
            ensure!(
                result.rows_affected() == batch.len() as u64,
                "{table} count mismatch"
            );
            total += result.rows_affected();
        }
        counts[table] = json!(total);
    }
    sqlx::query("UPDATE slo_snapshots SET probe_max_ms=p99_latency_ms,p99_latency_ms=NULL")
        .execute(&mut *tx)
        .await?;
    // An active canary has no trustworthy v3 deployment manifest. Finish it before migrating.
    ensure!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM legacy_releases WHERE smoke_result#>>'{canary,active}'='true')")
          .fetch_one(&mut *tx).await?,"finish active v3 canaries before cutover");
    counts["invalid_previous_cleared"]=json!(sqlx::query("UPDATE legacy_releases r SET previous_release_id=NULL
        WHERE previous_release_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM legacy_releases p WHERE p.id=r.previous_release_id
        AND p.gitlab_project_id=r.gitlab_project_id AND p.namespace=r.namespace AND p.deployment_name=r.deployment_name
        AND p.environment=r.environment AND p.revision<r.revision)").execute(&mut *tx).await?.rows_affected());
    // A v3 deletion audit cannot prove Kubernetes deletion. Exclude from active targets pending inspection.
    counts["preview_reconciliation"]=json!(sqlx::query("UPDATE legacy_releases r SET status='needs_reconciliation'
        WHERE environment='preview' AND status IN ('healthy','live','degraded','deploying')
        AND EXISTS (SELECT 1 FROM audit_logs a WHERE a.target=r.id AND a.action='preview.destroyed')")
        .execute(&mut *tx).await?.rows_affected());
    sqlx::query(
        "UPDATE legacy_releases SET status='needs_reconciliation' WHERE status='deploying'",
    )
    .execute(&mut *tx)
    .await?;
    for table in ["mr_reviews", "ci_heals", "sandbox_jobs"] {
        sqlx::query(&format!("UPDATE {table} SET status='interrupted' WHERE status IN ('running','queued','pending','reviewing')")).execute(&mut *tx).await?;
    }
    ensure!(
        sqlx::query("INSERT INTO releases SELECT * FROM legacy_releases")
            .execute(&mut *tx)
            .await
            .context("release identity conflict, reconcile before importing")?
            .rows_affected()
            == counts["releases"].as_u64().unwrap(),
        "releases count mismatch"
    );
    sqlx::query("INSERT INTO imported_sources(name,counts) VALUES('v3', $1)")
        .bind(&counts)
        .execute(&mut *tx)
        .await?;
    if dry_run {
        tx.rollback().await?
    } else {
        tx.commit().await?
    }
    Ok(json!({"dry_run":dry_run,"counts":counts}))
}

#[cfg(all(test, feature = "integration"))]
mod tests {
    use super::*;
    #[sqlx::test]
    async fn migration_is_atomic_and_single_use(pool: sqlx::PgPool) -> Result<()> {
        let db = Database { pool };
        let temp = tempfile::NamedTempFile::new()?;
        let c = Connection::open(temp.path())?;
        c.execute_batch(include_str!("../tests/legacy_schema.sql"))?;
        c.execute_batch("INSERT INTO repositories(id,gitlab_project_id,path_with_namespace,name,created_at,updated_at) VALUES('p',1,'a/b','b','a','b');
          INSERT INTO policy_settings VALUES('default','bad','date');
          INSERT INTO releases(id,gitlab_project_id,environment,git_ref,namespace,deployment_name,previous_release_id,status,created_at,updated_at)
          VALUES('r',1,'preview','main','p','mr-5','unrelated','degraded','a','b');
          INSERT INTO audit_logs(id,actor,action,target,created_at) VALUES('a','test','preview.destroyed','r','c');")?;
        assert!(sqlite(&db, temp.path(), false).await.is_err());
        assert!(db.list_repositories().await?.is_empty());
        c.execute_batch("UPDATE policy_settings SET value_json='{\"auto_preview_mr\":false}';")?;
        assert_eq!(
            sqlite(&db, temp.path(), true).await?["counts"]["releases"],
            1
        );
        assert!(db.list_repositories().await?.is_empty());
        sqlite(&db, temp.path(), false).await?;
        assert!(!db.get_policy().await?.auto_preview_mr);
        let release = db.get_release("r").await?.unwrap();
        assert_eq!(release.status, "needs_reconciliation");
        assert_eq!(release.previous_release_id, None);
        assert!(sqlite(&db, temp.path(), false).await.is_err());
        assert_eq!(
            c.query_row("SELECT status FROM releases", [], |r| r.get::<_, String>(0))?,
            "degraded"
        );
        Ok(())
    }
}
