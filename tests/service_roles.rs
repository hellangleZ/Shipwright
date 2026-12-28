#![cfg(feature = "integration")]
//! Black-box SQLx fixture. No external GitLab, model, Kubernetes or browser session is needed.
use anyhow::{ensure, Result};
use reqwest::Client;
use serde_json::{json, Value};
use std::{net::TcpListener, time::Duration};
use tokio::{process::Command, time::sleep};

#[sqlx::test]
async fn independent_processes_share_jobs_and_login_state(pool: sqlx::PgPool) -> Result<()> {
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    url.set_path(&name);
    let secret = uuid::Uuid::new_v4().to_string();
    let password = uuid::Uuid::new_v4().to_string();
    let account = "operator@example.test";
    let users =
        json!([{"email":account,"role":"admin","password_hash":bcrypt::hash(&password,4)?}]);
    let mut children = vec![];
    let mut hosts = vec![];
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()?;
    for role in ["api", "api", "worker", "scheduler"] {
        let addr = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_shipwright-server"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("SHIPWRIGHT_BIND_ADDR", addr.to_string())
            .env("DATABASE_URL", url.as_str())
            .env("CICD_AUTH_SECRET", &secret)
            .env("CICD_AUTH_USERS_JSON", users.to_string())
            .env("CICD_GITLAB_URL", "http://127.0.0.1:1")
            .env("CICD_GITLAB_WEBHOOK_SECRET", &secret)
            .env("SHIPWRIGHT_QWEN_BASE_URL", "http://127.0.0.1:1")
            .env("SHIPWRIGHT_QWEN_API_KEY", &secret)
            .env("SHIPWRIGHT_QWEN_MODEL", "initial-model")
            .env("RUST_LOG", "error")
            .arg(role)
            .kill_on_drop(true)
            .spawn()?;
        let host = format!("http://{addr}");
        for _ in 0..80 {
            ensure!(child.try_wait()?.is_none(), "{role} crashed");
            if client
                .get(format!("{host}/health/ready"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            sleep(Duration::from_millis(75)).await;
        }
        client
            .get(format!("{host}/health/live"))
            .send()
            .await?
            .error_for_status()?;
        children.push(child);
        hosts.push(host);
    }
    let (a, b) = (&hosts[0], &hosts[1]);
    let login: Value = client
        .post(format!("{a}/auth/login"))
        .json(&json!({"email":account,"password":password}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let token = login["access_token"].as_str().unwrap();
    for path in [
        "/auth/me",
        "/api/v2/repos",
        "/api/v3/models",
        "/api/v2/overview",
        "/api/v2/reviews",
        "/api/v2/heals",
        "/api/v2/releases",
        "/api/v2/audit",
        "/api/v3/queue",
        "/api/v3/jobs?state=failed",
        "/api/v3/options/0",
        "/api/v3/usage?days=7",
        "/api/v3/slo/config",
        "/api/v3/slo/snapshots",
        "/api/v3/sandbox/jobs",
    ] {
        let response = client
            .get(format!("{b}{path}"))
            .bearer_auth(token)
            .send()
            .await?;
        ensure!(
            response.status().is_success(),
            "GET {path} failed: {}",
            response.status()
        );
        let _: Value = response.json().await?;
    }
    sqlx::query("INSERT INTO repositories(id,gitlab_project_id,path_with_namespace,name,deploy_image,created_at,updated_at) VALUES ('repo',42,'org/app','app','original','a','b')").execute(&pool).await?;
    for (body, image) in [
        (json!({"deploy_port":8088}), json!("original")),
        (json!({"deploy_image":null}), Value::Null),
    ] {
        let reply: Value = client
            .put(format!("{a}/api/v2/repos/42/config"))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(reply["repository"]["deploy_image"], image);
        assert_eq!(reply["repository"]["deploy_port"], 8088);
    }
    let reply: Value = client
        .post(format!("{a}/api/v3/slo/evaluate"))
        .header("x-shipwright-language", "en")
        .bearer_auth(token)
        .json(&json!({"simulate_breach":true}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(reply["items"], json!([]));
    let id: String = sqlx::query_scalar("SELECT id FROM jobs WHERE actor=$1 AND state='succeeded'")
        .bind(account)
        .fetch_one(&pool)
        .await?;
    let job: Value = client
        .get(format!("{b}/api/v3/jobs/{id}"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(job["attempt"], 1);
    let locale: String =
        sqlx::query_scalar("SELECT task->>'output_language' FROM jobs WHERE id=$1")
            .bind(&id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(locale, "en");

    let model_url = format!("{a}/api/v3/models");
    let read_settings = || async {
        client
            .get(format!("{b}/api/v3/models"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let defaults = read_settings().await?;
    assert_eq!(defaults["automatic_language"], "en");
    assert_eq!(defaults["active"]["review"]["protocol"], "auto");
    assert!(!defaults.to_string().contains(&secret));
    for (iid, expected) in [(1, "en"), (2, "zh")] {
        let response: Value = client
            .post(format!("{a}/webhooks/gitlab"))
            .header("x-gitlab-token", &secret)
            .header(
                "x-shipwright-language",
                if expected == "en" { "zh" } else { "en" },
            )
            .json(
                &json!({"object_kind":"merge_request","project_id":42,"object_attributes":{
                    "action":"open","iid":iid,"last_commit":{"id":format!("snapshot-{iid}")}}}),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let id = response["job_ids"][0].as_str().unwrap();
        let queued: String =
            sqlx::query_scalar("SELECT task->>'output_language' FROM jobs WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(queued, expected);
        if iid == 1 {
            let patch = json!({"revision":0, "overrides":{"review":{"provider":"review","model":"dynamic-review","protocol":"claude"}},
                "repo_languages":{"42":"zh"}});
            let save = || {
                client
                    .put(&model_url)
                    .bearer_auth(token)
                    .json(&patch)
                    .send()
            };
            save().await?.error_for_status()?;
            let updated = read_settings().await?;
            assert_eq!(updated["active"]["review"]["model"], "dynamic-review");
            assert_eq!(updated["repo_languages"]["42"], "zh");
            assert_eq!(updated["revision"], 1);
            assert_eq!(save().await?.status(), 409);
            let original: String =
                sqlx::query_scalar("SELECT task->>'output_language' FROM jobs WHERE id=$1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(original, "en");
        }
    }
    client
        .put(&model_url)
        .bearer_auth(token)
        .json(&json!({"revision":1,"overrides":{},"repo_languages":{}}))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(read_settings().await?["active"], defaults["active"]);
    client
        .post(format!("{b}/auth/logout"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        client
            .get(format!("{a}/auth/me"))
            .bearer_auth(token)
            .send()
            .await?
            .status(),
        401
    );
    for mut child in children {
        child.kill().await?
    }
    Ok(())
}
