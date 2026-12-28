#![cfg(feature = "integration")]
//! Shipwright delivery and agent regressions.
//! Requires Rust, git, sh and python3 3.12 with pytest. Run against a disposable PostgreSQL instance with cargo test --features integration --test delivery_regressions.
//! All fixtures are temporary. The HTTP server listens only on loopback.
//! No live deployments, remote Git operations, models, or service credentials.
#![allow(dead_code)]
#[path = "../src/a100.rs"]
mod a100;
#[path = "../src/activity.rs"]
mod activity;
#[path = "../src/auth.rs"]
mod auth;
#[path = "../src/coding_agent.rs"]
mod coding_agent;
#[path = "../src/config.rs"]
mod config;
#[path = "../src/db.rs"]
mod db;
#[path = "../src/decision_gate.rs"]
mod decision_gate;
#[path = "../src/release_store.rs"]
mod release_store;
mod deployer {
    include!("../src/deployer.rs");
    pub fn runner_source() -> &'static str {
        BOOTSTRAP_RUNNER_PY
    }
}
#[path = "../src/enterprise.rs"]
mod enterprise;
#[path = "../src/github.rs"]
mod github;
#[path = "../src/gitlab.rs"]
mod gitlab;
#[path = "../src/graph.rs"]
mod graph;
#[path = "../src/healer.rs"]
mod healer;
#[path = "../src/inference.rs"]
mod inference;
#[path = "../src/k8s_job_runner.rs"]
mod k8s_job_runner;
#[path = "../src/language.rs"]
mod language;
#[path = "../src/memory.rs"]
mod memory;
#[path = "../src/models.rs"]
mod models;
#[path = "../src/protocol.rs"]
mod protocol;
#[path = "../src/reviewer.rs"]
mod reviewer;
#[path = "../src/sandbox.rs"]
mod sandbox;

// Route both kinds of probes to a test HTTP server, including Kubernetes DNS hosts.
fn local_client(server: &str) -> reqwest::Client {
    assert!(server.starts_with("http://127.0.0.1:"));
    reqwest::Client::builder()
        .no_proxy()
        .proxy(reqwest::Proxy::all(server).unwrap())
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap()
}

mod real_k8s {
    include!("../src/k8s.rs");
    pub fn probe_client(server: &str) -> K8sClient {
        K8sClient {
            api_base: String::new(),
            http: super::local_client(server),
            probe_http: super::local_client(server),
        }
    }
}
mod slo_watchdog {
    include!("../src/slo_watchdog.rs");
    pub fn route_probes_to(service: &mut SloWatchdogService, server: &str) {
        service.http = super::local_client(server);
    }
}

// A deterministic stand-in for the cluster, separate from the real HTTP probe test.
mod k8s {
    pub use crate::real_k8s::slugify_k8s;
    use anyhow::{bail, Result};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Mutex,
    };
    use tokio::sync::Notify;
    #[derive(Default)]
    pub struct K8sClient {
        pub fail_apply: AtomicBool,
        pub delayed: AtomicBool,
        pub fail_smoke: AtomicBool,
        pub traffic_requests: Mutex<Vec<Option<i64>>>,
        pub svc_updates: AtomicUsize,
        pub waiting: Notify,
        pub resume: Notify,
        pub deleted: AtomicUsize,
        pub images: Mutex<Vec<String>>,
    }
    #[allow(clippy::too_many_arguments)]
    impl K8sClient {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn is_in_cluster(&self) -> bool {
            true
        }
        pub async fn ensure_namespace(&self, _: &str) -> Result<()> {
            Ok(())
        }
        pub async fn pin_image(&self, image: &str) -> Result<String> {
            let name = image.split([':', '@']).next().unwrap();
            Ok(format!("{name}@sha256:{}", "1".repeat(64)))
        }
        pub async fn verify_service(&self, _: &str, _: &str, _: i64) -> Result<()> {
            Ok(())
        }
        pub async fn upsert_configmap(&self, _: &str, _: &str, _: Value, _: &str) -> Result<()> {
            Ok(())
        }
        pub async fn upsert_deployment(
            &self,
            _: &str,
            _: &str,
            _: &str,
            image: &str,
            _: i64,
            _: &str,
            _: &str,
            _: i64,
            _: Option<&str>,
            _: Option<Vec<&str>>,
            _: &str,
        ) -> Result<()> {
            self.images.lock().unwrap().push(image.into());
            if self.fail_apply.load(SeqCst) {
                bail!("test: deployment rejected by cluster")
            }
            Ok(())
        }
        pub async fn upsert_canary_deployment(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: i64,
            _: &str,
            _: &str,
            _: i64,
            _: Option<&str>,
            _: Option<Vec<&str>>,
            _: &str,
        ) -> Result<()> {
            Ok(())
        }
        pub async fn traffic(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: i64,
            weight: Option<i64>,
        ) -> Result<()> {
            self.traffic_requests.lock().unwrap().push(weight);
            Ok(())
        }
        pub async fn upsert_service(&self, _: &str, _: &str, _: &str, _: i64) -> Result<()> {
            self.svc_updates.fetch_add(1, SeqCst);
            Ok(())
        }
        pub async fn wait_deployment_ready(&self, _: &str, _: &str, _: u64) -> Value {
            if self.delayed.load(SeqCst) {
                self.waiting.notify_one();
                self.resume.notified().await;
                return json!({"ready":false});
            }
            json!({"ready":true,"commit_sha": if self.fail_apply.load(SeqCst) {Some(format!("00000002{}","c".repeat(32)))}else{None}})
        }
        pub async fn verify_target(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: i64,
            _: &str,
            _: bool,
        ) -> Result<String> {
            Ok(format!("example/app@sha256:{}", "1".repeat(64)))
        }
        pub async fn probe_service_http(&self, _: &str, _: &str, _: &str) -> Value {
            json!({"ok": !self.delayed.load(SeqCst) && !self.fail_smoke.load(SeqCst)})
        }
        pub async fn get_pods_and_logs(&self, _: &str, _: &str) -> Value {
            json!({"pods":[]})
        }
        pub async fn delete_deployment_and_service(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        pub async fn delete_deployment_only(&self, _: &str, _: &str) -> Result<()> {
            self.deleted.fetch_add(1, SeqCst);
            Ok(())
        }
        pub async fn scale_deployment(&self, _: &str, _: &str, _: i64) -> Result<()> {
            Ok(())
        }
        pub async fn run_ephemeral_job(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: u64,
        ) -> Result<(i32, String)> {
            bail!("unexpected job")
        }
        pub async fn delete_job_and_configmap(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }
}

mod regression {
    use super::*;
    use axum::{
        body::Bytes,
        http::{StatusCode, Uri},
        response::IntoResponse,
        Json, Router,
    };
    use models::{ReleaseRecord, RepositoryRecord};
    use serde_json::{json, Value};
    use slo_watchdog::{SloConfig, SloWatchdogService};
    use std::{
        process::Command,
        sync::{atomic::Ordering::SeqCst, Arc, Mutex},
        time::Duration,
    };
    use tempfile::{tempdir, TempDir};
    use tokio::net::TcpListener;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    type Calls = Arc<Mutex<Vec<(String, Value)>>>;
    struct Fixture {
        _dir: TempDir,
        server: String,
        db: Arc<db::Database>,
        kube: Arc<k8s::K8sClient>,
        cd: Arc<deployer::CdDeployerService>,
        slo: SloWatchdogService,
        reviewer: reviewer::MrReviewerService,
        healer: healer::CiHealerService,
        agent: coding_agent::CodingAgent,
        sandbox: Arc<sandbox::SandboxManager>,
        memory: Arc<memory::MemoryService>,
        calls: Calls,
    }

    // The model is scripted. Git, lookup tools, patching and Python tests are real.
    fn repair_turn(req: &Value) -> Value {
        let mode = req["instructions"].as_str().unwrap();
        let previous = req["previous_response_id"].as_str().unwrap_or("");
        let (id, steps): (&str, Vec<(&str, Value)>) = match previous {
            "" => (
                "read",
                vec![
                    ("glob", json!({"pattern":"**/*.py"})),
                    ("find_symbol", json!({"name":"total"})),
                    ("grep_search", json!({"query":"total","glob":"**/*.py"})),
                    ("search_code", json!({"query":"total"})),
                    ("read_file", json!({"path":"calc.py"})),
                    ("read_file", json!({"path":"test_calc.py"})),
                ],
            ),
            "read" => (
                "apply",
                vec![(
                    "apply_patch",
                    json!({"patch":concat!(
                        "--- a/calc.py\n+++ b/calc.py\n@@ -1,2 +1,2 @@\n def total(a, b):\n-    return a - b\n+    return a + b\n",
                        "--- a/test_calc.py\n+++ b/test_calc.py\n@@ -4,2 +4,4 @@\n     def test_zero(self):\n         self.assertEqual(total(1, 0), 1)\n+    def test_pair(self):\n+        self.assertEqual(total(2, 3), 5)\n"
                    )}),
                )],
            ),
            "apply" => ("tested", vec![("run_tests", json!({}))]),
            "tested" if !mode.starts_with("QA_EARLY") => ("seen", vec![("git_diff", json!({}))]),
            "seen" if mode.starts_with("QA_LATE") => (
                "modified",
                vec![(
                    "edit_file",
                    json!({
                        "path":"calc.py","old_str":"a + b","new_str":"a * b"
                    }),
                )],
            ),
            _ => (
                "end",
                vec![(
                    "finish",
                    json!({"summary":"Correct addition and check a nonzero pair.","commit_message":"fix: add both inputs"}),
                )],
            ),
        };
        let output=steps.into_iter().enumerate().map(|(i,(name,args))|json!({
            "type":"function_call","call_id":format!("{id}-{i}"),"name":name,"arguments":args.to_string()
        })).collect::<Vec<_>>();
        json!({"id":id,"output":output})
    }

    async fn serve_fixture(calls: Calls, pipeline_failed: bool) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(move |uri: Uri, body: Bytes| {
            let calls=calls.clone();
            async move {
                let path=uri.path();
                let data: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let regression=data["state"].as_str().unwrap_or("").contains("AssertionError");
                let scripted=(path=="/muse/responses" && data["instructions"].as_str().is_some_and(|s|s.starts_with("QA_"))).then(||repair_turn(&data));
                calls.lock().unwrap().push((path.to_string(),data));
                if let Some(value)=scripted{return Json(value).into_response()}
                let output = match path {
                    "/health" | "/qwen/responses" | "/qwen/chat/completions" | "/embed" | "/api/v4/projects/42/jobs/13/retry" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    "/" => json!({"page":"home"}),
                    "/api/v4/projects/42" => json!({"id":42,"path_with_namespace":"team/demo","default_branch":"main"}),
                    "/api/v4/projects/42/pipelines" => json!([{"id":22,"sha":SHA,"status":if pipeline_failed {"failed"} else {"success"},"source":"push","ref":"main"}]),
                    "/api/v4/projects/42/pipelines/22/jobs" => json!([{"id":13,"status":"failed","commit":{"id":SHA},"ref":"main"}]),
                    "/api/v4/projects/42/jobs/13/trace" => return "temporary runner outage".into_response(),
                    "/api/v4/projects/42/pipelines/23/jobs" => json!([{"id":14,"status":"failed","commit":{"id":SHA},"ref":"main"}]),
                    "/api/v4/projects/42/jobs/14/trace" => return "AssertionError".into_response(),
                    "/api/v4/projects/42/merge_requests" => json!([]),
                    "/api/v4/projects/42/repository/tree" => json!([{"type":"blob","path":"README.md"},{"type":"blob","path":"old.py"},{"type":"blob","path":"actual.py"}]),
                    p if p.ends_with("/diff") => json!([{"new_path":"actual.py","old_path":"actual.py","diff":"+value=2"}]),
                    p if p.ends_with("/compare") => json!({"diffs":[{"new_path":"actual.py","old_path":"actual.py","diff":"+value=2"}]}),
                    p if p.contains("/repository/commits/") => json!({"id":SHA,"title":"update calculation"}),
                    p if p.contains("/repository/files/helm%2Fvalues.yaml/") => {
                        let tag=if uri.query()==Some("ref=main") {"moving"} else {"pinned"};
                        return format!("image:\n  repository: example/app\n  tag: {tag}\n").into_response();
                    }
                    p if p.contains("/repository/files/") => return "def old(): return 0\n".into_response(),
                    p if p.ends_with("/changes") => json!({"sha":SHA,"title":"change","source_branch":"work","target_branch":"main","changes":[{"new_path":"actual.py","old_path":"actual.py","diff":"+value = 2"}]}),
                    "/decide" if regression => json!({"answers":{"category":{"choice":"code_regression"},"should_auto_heal":{"noul":0.99}}}),
                    "/decide" => json!({"answers":{"category":{"choice":"infra_flake"},"should_auto_retry":{"noul":0.99},"auto_deploy_safe":{"noul":0.99},"needs_human_approval":{"noul":0.01}}}),
                    "/muse/responses" => json!({"id":"turn","output":[{"type":"function_call","call_id":"write","name":"write_file","arguments":{"path":"calc.py","content":"def calc(): return 2\n"}}]}),
                    "/graph" => json!({"results":[],"errors":[]}),
                    _ => json!({"id":1})
                };
                Json(output).into_response()
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        server
    }
    fn local_config(dir: &TempDir, server: &str) -> config::Config {
        config::Config {
            app_name: "test".into(),
            app_version: "test".into(),
            bind_addr: "127.0.0.1:0".into(),
            db_path: dir.path().join("case.db"),
            workspace_root: dir.path().to_path_buf(),
            auth_secret: String::new(),
            auth_users_json: "[]".into(),
            auth_token_ttl_secs: 60,
            gitlab_url: server.into(),
            gitlab_public_url: server.into(),
            gitlab_token: String::new(),
            gitlab_webhook_secret: String::new(),
            webhook_callback_url: String::new(),
            muse_base_url: format!("{server}/muse"),
            muse_model: "fixture".into(),
            muse_api_key: "fixture".into(),
            qwen_base_url: format!("{server}/qwen"),
            qwen_model: "fixture".into(),
            qwen_api_key: "fixture".into(),
            decision_url: format!("{server}/decide"),
            decision_api_key: "fixture".into(),
            embed_url: format!("{server}/embed"),
            embed_model: "fixture".into(),
            rerank_url: format!("{server}/rerank"),
            rerank_model: "fixture".into(),
            qdrant_url: format!("{server}/vectors"),
            qdrant_prefix: "demo".into(),
            neo4j_url: format!("{server}/graph"),
            k8s_preview_namespace: "preview".into(),
            k8s_staging_namespace: "staging".into(),
            k8s_prod_namespace: "prod".into(),
            k8s_sandbox_namespace: "sandbox".into(),
            k8s_python_image: "python:3.12".into(),
            public_base_url: server.into(),
            gitlab_oauth_client_id: String::new(),
            gitlab_oauth_client_secret: String::new(),
            gitlab_oauth_redirect_uri: String::new(),
        }
    }
    fn repo(image: Option<&str>) -> RepositoryRecord {
        RepositoryRecord {
            id: "demo".into(),
            gitlab_project_id: 42,
            path_with_namespace: "team/demo".into(),
            name: "demo".into(),
            default_branch: "main".into(),
            web_url: String::new(),
            http_url: String::new(),
            webhook_id: None,
            indexed_commit_sha: None,
            indexed_chunks: 0,
            indexed_nodes: 0,
            indexed_edges: 0,
            indexed_at: Some("2026-01-01".into()),
            deploy_image: image.map(String::from),
            deploy_port: 8000,
            health_path: "/health".into(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
    fn release(n: i64, status: &str) -> ReleaseRecord {
        ReleaseRecord {
            id: format!("rev{n}"),
            repo_id: Some("demo".into()),
            gitlab_project_id: 42,
            project_path: "team/demo".into(),
            environment: "staging".into(),
            git_ref: "main".into(),
            commit_sha: format!("{n:08x}{}", "c".repeat(32)),
            mr_iid: None,
            namespace: "staging".into(),
            deployment_name: "team-demo-staging".into(),
            service_name: "team-demo-staging".into(),
            configmap_name: String::new(),
            revision: n,
            previous_release_id: None,
            preview_url: None,
            status: status.into(),
            decision: json!({}),
            approval_status: "not_required".into(),
            approved_by: None,
            approval_comment: None,
            smoke_result: json!({"ok":matches!(status, "healthy"|"superseded")}),
            pod_status: json!({}),
            rollback_reason: None,
            created_at: format!("2026-02-01T00:{:02}:{:02}Z", n / 60, n % 60),
            updated_at: String::new(),
        }
    }
    impl Fixture {
        async fn new(pool: sqlx::PgPool) -> Self {
            Self::with_image(pool, Some("example/app:{short_sha}")).await
        }
        async fn with_image(pool: sqlx::PgPool, image: Option<&str>) -> Self {
            Self::scenario(pool, image, false).await
        }
        async fn scenario(pool: sqlx::PgPool, image: Option<&str>, pipeline_failed: bool) -> Self {
            let dir = tempdir().unwrap();
            let calls = Calls::default();
            let server = serve_fixture(calls.clone(), pipeline_failed).await;
            let cfg = local_config(&dir, &server);
            let db = Arc::new(db::Database { pool });
            db.upsert_repository(repo(image), Default::default())
                .await
                .unwrap();
            let a100 = Arc::new(a100::A100Gateway::new(cfg.clone()));
            let git = Arc::new(gitlab::GitLabClient::new(&cfg));
            let graph = Arc::new(graph::CodeGraphService::new(a100.clone()));
            let memory = Arc::new(memory::MemoryService::new(
                db.clone(),
                a100.clone(),
                git.clone(),
                graph,
            ));
            let gate = Arc::new(decision_gate::DecisionGateService::new(
                db.clone(),
                a100.clone(),
            ));
            let kube = Arc::new(k8s::K8sClient::default());
            let cd = Arc::new(deployer::CdDeployerService::new(
                cfg.clone(),
                db.clone(),
                git.clone(),
                kube.clone(),
                memory.clone(),
                gate.clone(),
            ));
            let ent = Arc::new(enterprise::EnterpriseService::new(cfg, db.clone()));
            let mut slo = SloWatchdogService::new(db.clone(), kube.clone(), cd.clone(), ent);
            slo_watchdog::route_probes_to(&mut slo, &server);
            let sandbox = Arc::new(sandbox::SandboxManager::new(
                dir.path().to_path_buf(),
                &server,
            ));
            let reviewer = reviewer::MrReviewerService::new(
                db.clone(),
                a100.clone(),
                git.clone(),
                memory.clone(),
                gate.clone(),
                sandbox.clone(),
            );
            // A deliberate I/O failure isolates the instant when auto-heal attempts a workspace.
            let unavailable = dir.path().join("unavailable");
            std::fs::write(&unavailable, "fixture file, not a directory").unwrap();
            let build_sandbox = Arc::new(sandbox::SandboxManager::new(unavailable, &server));
            let healer = healer::CiHealerService::new(
                db.clone(),
                a100.clone(),
                git,
                memory.clone(),
                gate,
                build_sandbox,
            );
            let agent = coding_agent::CodingAgent::new(a100, sandbox.clone(), memory.clone(), 42);
            Self {
                _dir: dir,
                db,
                kube,
                server,
                cd,
                slo,
                reviewer,
                healer,
                agent,
                sandbox,
                memory,
                calls,
            }
        }
        async fn start_canary(&self) {
            self.db.save_release(&release(1, "healthy")).await.unwrap();
            let current = self
                .cd
                .start_canary_rollout("rev1", "work", 25, "qa")
                .await
                .unwrap();
            assert_eq!(current.smoke_result["canary"]["ready"], true);
        }
        async fn preview(&self, id: i64) -> ReleaseRecord {
            self.cd
                .create_and_maybe_deploy(
                    42,
                    "preview",
                    "work",
                    None,
                    Some(id),
                    "success",
                    "qa",
                    false,
                )
                .await
                .unwrap()
        }
        async fn pair(&self) {
            self.db
                .save_release(&release(1, "superseded"))
                .await
                .unwrap();
            if self
                .db
                .get_repository_by_gitlab_id(42)
                .await
                .unwrap()
                .unwrap()
                .deploy_image
                .is_some()
            {
                let artifact = json!({"image":format!("example/app@sha256:{}", "1".repeat(64)),
                    "sha":release(1,"healthy").commit_sha,"port":8000,"probe":"/health","bundle":null});
                sqlx::query("INSERT INTO release_artifacts VALUES('rev1',$1,now())")
                    .bind(artifact)
                    .execute(&self.db.pool)
                    .await
                    .unwrap();
            }
            let mut current = release(2, "healthy");
            current.previous_release_id = Some("rev1".into());
            self.db.save_release(&current).await.unwrap();
        }
        fn hits(&self, path: &str) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| p == path)
                .count()
        }
    }

    // Release behaviour across approval, rollout, and operator checks.
    #[sqlx::test]
    async fn check_post_apply_failure(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        f.kube.fail_smoke.store(true, SeqCst);
        let err =
            f.cd.create_and_maybe_deploy(42, "staging", "work", None, None, "", "qa", false)
                .await
                .unwrap_err();
        let old = f.db.release("rev1").await.unwrap();
        let newest =
            f.db.list_releases(Some(42), Some("staging"), 10)
                .await
                .unwrap();
        assert_eq!(f.kube.images.lock().unwrap().len(), 1);
        assert_eq!(old.status, "degraded");
        assert_eq!(old.smoke_result["needs_reconciliation"], true);
        assert_eq!(newest[0].status, "needs_reconciliation");
        assert_eq!(f.kube.svc_updates.load(SeqCst), 1);
        assert!(err.to_string().contains("health probe failed"));
        let still_unknown = f.cd.refresh_live_status("rev1").await.unwrap();
        assert_eq!(still_unknown.smoke_result["needs_reconciliation"], true);
        f.kube.fail_smoke.store(false, SeqCst);
        let unverified = f.cd.refresh_live_status("rev1").await.unwrap();
        assert_eq!(unverified.status, "degraded");
        sqlx::query("INSERT INTO release_artifacts VALUES('rev1',$1,now())")
            .bind(
                json!({"image":format!("example/app@sha256:{}", "1".repeat(64)),
                "sha":old.commit_sha,"port":8000,"probe":"/health","bundle":null}),
            )
            .execute(&f.db.pool)
            .await
            .unwrap();
        let verified = f.cd.refresh_live_status("rev1").await.unwrap();
        assert_eq!(verified.status, "healthy");
        assert!(verified.smoke_result["needs_reconciliation"].is_null());
        assert_eq!(f.db.release(&newest[0].id).await.unwrap().status, "failed");
        assert!(f
            .db
            .record_probe(&old, json!({"ok":false}), json!({}))
            .await
            .is_err());
    }
    #[sqlx::test]
    async fn check_production_traffic(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let mut prod = release(1, "healthy");
        prod.environment = "production".into();
        prod.namespace = "prod".into();
        prod.deployment_name = "team-demo-production".into();
        prod.service_name = prod.deployment_name.clone();
        f.db.save_release(&prod).await.unwrap();
        assert!(f.db.get_policy().await.unwrap().require_prod_approval);
        let pending =
            f.cd.start_canary_rollout("rev1", "work", 17, "qa")
                .await
                .unwrap();
        assert_eq!(pending.status, "waiting_approval");
        assert_eq!(pending.decision["plan"]["weight_pct"], 17);
        assert_eq!(f.hits("/decide"), 1);
        assert!(f.kube.traffic_requests.lock().unwrap().is_empty());
        let stable =
            f.cd.approve_and_deploy(&pending.id, "manager", "17%")
                .await
                .unwrap();
        assert_eq!(stable.smoke_result["canary"]["ready"], true);
        assert_eq!(&*f.kube.traffic_requests.lock().unwrap(), &[Some(17)]);
        let req = f.cd.promote_canary("rev1", "qa").await.unwrap();
        assert_eq!(req.status, "waiting_approval");
        assert_eq!(req.decision["plan"]["kind"], "promotion");
        assert!(f.kube.images.lock().unwrap().is_empty());
        let next =
            f.cd.approve_and_deploy(&req.id, "manager", "100%")
                .await
                .unwrap();
        assert_eq!(next.status, "healthy");
        assert_eq!(next.approved_by.as_deref(), Some("manager"));
        assert_eq!(next.smoke_result["canary"]["active"], false);
    }
    #[sqlx::test]
    async fn check_duplicate_approvals(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let apply = || {
            f.cd.create_and_maybe_deploy(42, "production", "work", None, None, "", "qa", false)
        };
        let first = apply().await.unwrap();
        let second = apply().await.unwrap();
        assert_eq!(first.status, "waiting_approval");
        assert_eq!(second.status, "waiting_approval");
        assert_eq!(first.commit_sha, second.commit_sha);
        assert_eq!(first.id, second.id);
        assert!(f.db.artifact(&first.id).await.unwrap().is_none());
        f.db.update_deploy_config(42, None, Some(9000), None)
            .await
            .unwrap();
        let changed = apply().await.unwrap();
        assert_ne!(first.id, changed.id);
        let active =
            f.cd.approve_and_deploy(&changed.id, "manager", "ok")
                .await
                .unwrap();
        assert_eq!(active.status, "healthy");
        assert!(f.db.artifact(&active.id).await.unwrap().is_some());
        assert_eq!(f.db.release(&first.id).await.unwrap().status, "expired");
        assert!(f
            .cd
            .approve_and_deploy(&first.id, "manager", "ok")
            .await
            .is_err());
    }
    #[sqlx::test]
    async fn check_pending_snapshot(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let r =
            f.cd.create_and_maybe_deploy(42, "production", "work", None, None, "", "qa", false)
                .await
                .unwrap();
        assert_eq!(r.status, "waiting_approval");
        let before =
            f.db.get_repository_by_gitlab_id(42)
                .await
                .unwrap()
                .unwrap()
                .deploy_image;
        f.db.update_deploy_config(42, Some(Some("example/new:another".to_owned())), None, None)
            .await
            .unwrap();
        assert_eq!(before.as_deref(), Some("example/app:{short_sha}"));
        assert!(f
            .cd
            .approve_and_deploy(&r.id, "manager", "qa")
            .await
            .is_err());
        assert!(f.kube.images.lock().unwrap().is_empty());
        assert_eq!(f.db.release(&r.id).await.unwrap().status, "expired");
    }
    #[sqlx::test]
    async fn check_rapid_samples(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        let config = f.slo.get_config().await.unwrap();
        let one = f.slo.evaluate_due(false, true).await.unwrap();
        let manual = f.slo.evaluate_due(false, false).await.unwrap();
        assert_eq!(config.check_interval_secs, 60);
        assert_eq!(one[0]["consecutive_breaches"], 1);
        assert_eq!(manual[0]["action_taken"], "probe_only");
        assert!(manual[0]["breached"] == true);
        assert!(f.slo.evaluate_due(false, true).await.unwrap().is_empty());
        let count: i64 =
            sqlx::query_scalar("SELECT breaches FROM slo_counters WHERE release_id='rev1'")
                .fetch_one(&f.db.pool)
                .await
                .unwrap();
        assert_eq!(count, 1);
        sqlx::query("UPDATE slo_counters SET sampled_at=now()-interval '61 seconds'")
            .execute(&f.db.pool)
            .await
            .unwrap();
        let next = f.slo.evaluate_due(false, true).await.unwrap();
        assert_eq!(next[0]["consecutive_breaches"], 2);
    }

    #[sqlx::test]
    async fn destroyed_preview_is_terminal_even_if_probe_returns_late(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.kube.delayed.store(true, SeqCst);
        let close = async {
            f.kube.waiting.notified().await;
            let row =
                f.db.list_releases(Some(42), Some("preview"), 1)
                    .await
                    .unwrap()
                    .remove(0);
            assert_eq!(
                f.cd.destroy_preview(&row.id, "qa").await.unwrap().status,
                "destroyed"
            );
            f.kube.resume.notify_one();
            row.id
        };
        let deploy = f.cd.create_and_maybe_deploy(
            42,
            "preview",
            "work",
            None,
            Some(5),
            "success",
            "qa",
            false,
        );
        let (id, _) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(close, deploy)
        })
        .await
        .unwrap();
        assert_eq!(
            f.db.get_release(&id).await.unwrap().unwrap().status,
            "destroyed"
        );
    }
    #[sqlx::test]
    async fn new_preview_has_no_predecessor_in_another_mr(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let a = f.preview(4).await;
        assert_eq!(a.status, "healthy");
        let b = f.preview(7).await;
        assert_ne!(a.deployment_name, b.deployment_name);
        assert!(
            b.previous_release_id.is_none(),
            "MR 7 points to MR 4 = {}",
            b.previous_release_id.as_ref() == Some(&a.id)
        );
    }
    #[sqlx::test]
    async fn failed_restore_does_not_claim_success(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.pair().await;
        f.kube.fail_apply.store(true, SeqCst);
        let result =
            f.cd.rollback_release("rev2", "regression", "qa", None)
                .await;
        let current = f.db.get_release("rev2").await.unwrap().unwrap();
        let target = f.db.get_release("rev1").await.unwrap().unwrap();
        let incidents = f.db.list_memory(Some("incident"), 10).await.unwrap().len();
        assert!(result.is_err() && incidents == 0 && target.status == "superseded");
        assert_eq!(f.kube.images.lock().unwrap().len(), 1);
        assert_ne!(
            current.status,
            "rolled_back",
            "target state = {}, Ok = {}, incidents = {}",
            target.status,
            result.is_ok(),
            incidents
        );
    }
    #[sqlx::test]
    async fn failed_revision_is_not_a_rollback_candidate(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "failed")).await.unwrap();
        f.db.save_release(&release(2, "degraded")).await.unwrap();
        let _ =
            f.cd.rollback_release("rev2", "bad rollout", "qa", None)
                .await;
        assert!(
            f.kube.images.lock().unwrap().is_empty(),
            "a never-healthy release was applied"
        );
    }
    #[sqlx::test]
    async fn pending_release_does_not_hide_the_live_revision_from_slo(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        f.db.save_release(&release(2, "waiting_approval"))
            .await
            .unwrap();
        let snapshots = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0]["release_id"], "rev1");
    }
    #[sqlx::test]
    async fn restored_release_is_still_monitored(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.pair().await;
        let out =
            f.cd.rollback_release("rev2", "quality", "qa", None)
                .await
                .unwrap();
        assert_eq!(out["restored_release"]["status"], "healthy");
        let snapshots = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(snapshots.len(), 1);
    }
    #[sqlx::test]
    async fn slo_does_not_report_automatic_restore_if_apply_failed(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.pair().await;
        f.kube.fail_apply.store(true, SeqCst);
        f.slo
            .save_config(SloConfig {
                consecutive_breaches_to_rollback: 1,
                ..SloConfig::default()
            })
            .await
            .unwrap();
        let snapshots = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(f.hits("/health"), 5);
        assert_eq!(snapshots[0]["action_taken"], "rollback_failed");
        assert_eq!(f.kube.images.lock().unwrap().len(), 1);
    }
    #[sqlx::test]
    async fn control_one_live_release_produces_one_slo_snapshot(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        let snapshots = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(f.hits("/health"), 5);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0]["release_id"], "rev1");
    }
    #[sqlx::test]
    async fn control_restore_with_available_cluster(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.pair().await;
        let out =
            f.cd.rollback_release("rev2", "regression", "qa", None)
                .await
                .unwrap();
        assert_eq!(out["restored_release"]["status"], "healthy");
        assert_eq!(
            out["restored_release"]["commit_sha"],
            release(1, "healthy").commit_sha
        );
        assert_eq!(out["rolled_back_release"]["status"], "rolled_back");
    }
    #[sqlx::test]
    async fn probe_keeps_canary_operation_state(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.start_canary().await;
        let refreshed = f.cd.refresh_live_status("rev1").await.unwrap();
        assert_eq!(
            refreshed.smoke_result["canary"]["active"], true,
            "after a successful probe: {}",
            refreshed.smoke_result
        );
    }
    #[sqlx::test]
    async fn failed_promotion_is_never_reported_as_success(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.start_canary().await;
        f.kube.fail_apply.store(true, SeqCst);
        let result = f.cd.promote_canary("rev1", "qa").await;
        let old = f.db.get_release("rev1").await.unwrap().unwrap();
        assert!(result.is_err() && f.kube.deleted.load(SeqCst) == 0);
        assert_ne!(
            old.smoke_result["canary"]["promoted"],
            true,
            "new = {:?}, delete calls = {}",
            result.map(|out| out.status),
            f.kube.deleted.load(SeqCst)
        );
    }
    #[sqlx::test]
    async fn successful_canary_promotion_has_one_live_revision(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.start_canary().await;
        let next = f.cd.promote_canary("rev1", "qa").await.unwrap();
        assert_eq!(next.status, "healthy");
        let rows =
            f.db.list_releases(Some(42), Some("staging"), 20)
                .await
                .unwrap();
        let live: Vec<_> = rows
            .iter()
            .filter(|r| r.status == "healthy")
            .map(|r| r.revision)
            .collect();
        assert_eq!(live, vec![next.revision]);
    }
    #[sqlx::test]
    async fn helm_rollback_reads_the_original_commit(pool: sqlx::PgPool) {
        let f = Fixture::with_image(pool, None).await;
        f.pair().await;
        f.cd.rollback_release("rev2", "regression", "qa", None)
            .await
            .unwrap();
        assert_eq!(
            f.kube.images.lock().unwrap().as_slice(),
            ["example/app:pinned"]
        );
    }
    #[sqlx::test]
    async fn homepage_200_does_not_mask_failed_health_endpoint(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let client = real_k8s::probe_client(&f.server);
        let result = client
            .probe_service_http("staging", "demo", "/health")
            .await;
        assert_eq!(result["checks"][0]["status_code"], 503);
        assert_eq!(result["checks"][1]["status_code"], 200);
        assert_eq!(result["ok"], false);
    }
    #[sqlx::test]
    async fn explicit_image_removal_persists(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let saved =
            f.db.update_deploy_config(42, Some(None), None, None)
                .await
                .unwrap();
        assert_eq!(saved.deploy_image, None);
    }
    #[sqlx::test]
    async fn resync_preserves_deployment_settings_and_a_stable_default_repo(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let first =
            f.db.update_deploy_config(
                42,
                Some(Some("registry/demo:v1".into())),
                Some(9001),
                Some("/ready"),
            )
            .await
            .unwrap();
        let mut other = repo(None);
        other.id = "other".into();
        other.gitlab_project_id = 23;
        other.path_with_namespace = "team/other".into();
        other.created_at = first.created_at;
        f.db.upsert_repository(other, Default::default())
            .await
            .unwrap();
        let ids = || async {
            f.db.list_repositories()
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.gitlab_project_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids().await, [42, 23]);
        let req: models::ConnectRepoRequest = serde_json::from_value(
            json!({"gitlab_project_id":42,"register_webhook":true,"index_now":true}),
        )
        .unwrap();
        let mut refreshed = repo(None);
        refreshed.default_branch = "develop".into();
        let saved =
            f.db.upsert_repository(refreshed, req.deployment)
                .await
                .unwrap();
        assert_eq!(saved.default_branch, "develop");
        assert_eq!(saved.deploy_image.as_deref(), Some("registry/demo:v1"));
        assert_eq!(saved.deploy_port, 9001);
        assert_eq!(saved.health_path, "/ready");
        assert_eq!(ids().await, [42, 23]);
        let explicit: models::ConnectRepoRequest = serde_json::from_value(
            json!({"gitlab_project_id":42,"deploy_port":8200,"deploy_image":null}),
        )
        .unwrap();
        let saved =
            f.db.upsert_repository(repo(None), explicit.deployment)
                .await
                .unwrap();
        assert_eq!(saved.deploy_image, None);
        assert_eq!(saved.deploy_port, 8200);
        assert_eq!(saved.health_path, "/ready");
    }
    #[sqlx::test]
    async fn failed_ci_for_the_selected_sha_is_honored(pool: sqlx::PgPool) {
        let f = Fixture::scenario(pool, Some("example/app:{short_sha}"), true).await;
        let req: models::CreateReleaseRequest =
            serde_json::from_value(json!({"gitlab_project_id":42})).unwrap();
        let row =
            f.cd.create_and_maybe_deploy(
                42,
                "staging",
                "main",
                None,
                None,
                &req.ci_status,
                "qa",
                false,
            )
            .await
            .unwrap();
        assert_eq!(row.commit_sha, SHA);
        assert_eq!(
            row.status,
            "blocked",
            "default CI = {}, pipeline list calls = {}",
            req.ci_status,
            f.hits("/api/v4/projects/42/pipelines")
        );
    }
    #[sqlx::test]
    async fn unavailable_review_models_do_not_publish_success(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let r = f.reviewer.review_mr(42, 3, true, "qa").await;
        assert_eq!(f.hits("/qwen/responses"), 2);
        // HTTP 503 indicates provider unavailability, not an unsupported protocol.
        assert_eq!(f.hits("/qwen/messages"), 0);
        assert_eq!(f.hits("/qwen/chat/completions"), 0);
        let calls = f.calls.lock().unwrap();
        let passed = calls.iter().any(|(path, body)| {
            path.ends_with(&format!("/statuses/{SHA}"))
                && body["name"] == "shipwright/review"
                && body["state"] == "success"
        });
        assert!(
            !passed,
            "both review calls failed; persisted review = {:?}",
            r.map(|v| (v.status, v.summary))
        );
    }
    #[sqlx::test]
    async fn gitlab_503_is_not_a_successful_retry(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let r = f
            .healer
            .heal_failed_pipeline(42, 22, Some(13), Some(3), "gitlab-webhook")
            .await;
        assert_eq!(f.hits("/api/v4/projects/42/jobs/13/retry"), 1);
        assert!(
            !matches!(r,Ok(ref h) if h.status=="retried_flake"),
            "job retry received 503 but was recorded as retried_flake"
        );
    }
    #[sqlx::test]
    async fn agent_edits_two_files_and_requires_final_proof(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        for (mode, budget) in [
            ("QA_OK", 5),
            ("QA_EARLY", 4),
            ("QA_LATE", 6),
            ("QA_UNFINISHED", 4),
        ] {
            let workspace = tempdir().unwrap();
            let ws = workspace.path();
            let git = |args: &[&str]| {
                assert!(Command::new("git")
                    .current_dir(ws)
                    .args(args)
                    .status()
                    .unwrap()
                    .success());
            };
            git(&["init", "-q"]);
            std::fs::write(ws.join("calc.py"), "def total(a, b):\n    return a - b\n").unwrap();
            std::fs::write(ws.join("test_calc.py"), "from calc import total\nimport unittest\nclass Tests(unittest.TestCase):\n    def test_zero(self):\n        self.assertEqual(total(1, 0), 1)\n").unwrap();
            git(&["add", "."]);
            git(&[
                "-c",
                "user.name=QA",
                "-c",
                "user.email=qa@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ]);
            let cmd = "python3 -m unittest discover -v"
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let run = f
                .agent
                .run(
                    ws,
                    mode,
                    "Fix total and cover the failing case",
                    &cmd,
                    budget,
                )
                .await;
            if mode != "QA_OK" {
                assert!(run.is_err(), "{mode} must not authorize a commit");
                continue;
            }
            let done = run.unwrap();
            assert_eq!(done.changed_files, ["calc.py", "test_calc.py"]);
            assert!(
                done.test_output.contains("Ran 2 tests"),
                "{}",
                done.test_output
            );
            assert!(
                done.trace.iter().all(|step| step["ok"] == true),
                "{:?}",
                done.trace
            );
            assert!(done.patch_diff.contains("+    return a + b"));
            assert_eq!(done.test_command, cmd.join(" "));
            let calls = f.calls.lock().unwrap();
            let input = &calls
                .iter()
                .filter(|(p, _)| p == "/muse/responses")
                .nth(1)
                .unwrap()
                .1["input"];
            assert!(input[3]["output"].as_str().unwrap().contains("def total"));
        }
    }

    #[sqlx::test]
    async fn control_empty_unittest_run_is_rejected_on_python312(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let workspace = tempdir().unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(workspace.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(workspace.path().join("app.py"), "value = 1\n").unwrap();
        let cmd = f
            .sandbox
            .detect_test_command(&f.sandbox.list_files(workspace.path()));
        let result = f
            .agent
            .run(workspace.path(), "QA", "add calc", &cmd, 1)
            .await;
        assert_eq!(f.hits("/muse/responses"), 1);
        assert!(workspace.path().join("calc.py").exists());
        if let Ok(run) = result {
            assert!(
                !run.verified,
                "empty project verified = true: {}",
                run.test_output
            );
        }
    }
    #[test]
    fn control_job_reports_failure_for_pytest_only() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        let bundle = std::collections::HashMap::from([(
            "tests/test_calc.py".to_string(),
            "def test_calc():\n    assert 1 == 2\n".to_string(),
        )]);
        for (path, body) in &bundle {
            std::fs::write(dir.path().join(path), body).unwrap();
        }
        let command = k8s_job_runner::K8sJobSandboxRunner::detect_shell_test_cmd(&bundle);
        let out = Command::new("sh")
            .arg("-c")
            .arg(&command)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{}\n{}",
            command,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[sqlx::test]
    async fn embed_failure_preserves_previous_code_index(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        let result = f.memory.build_index(42, Some("main"), false).await;
        assert!(result.is_err());
        assert!(f.hits("/embed") > 0);
        let calls = f.calls.lock().unwrap();
        assert!(
            !calls
                .iter()
                .any(|(path, _)| path.contains("demo_code/points/delete")),
            "delete-by-project was sent before embeddings were available"
        );
    }
    #[test]
    fn mixed_python_suite_catches_failing_pytest_function() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        let contents="import unittest\nclass Control(unittest.TestCase):\n    def test_ok(self):\n        self.assertEqual(1, 1)\ndef test_calc():\n    assert 1 == 2\n";
        let bundle = std::collections::HashMap::from([(
            "tests/test_calc.py".to_string(),
            contents.to_string(),
        )]);
        std::fs::write(dir.path().join("tests/test_calc.py"), contents).unwrap();
        let baseline = Command::new("python3")
            .args(["-m", "pytest", "-q"])
            .env("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&baseline.stdout).contains("1 failed, 1 passed"),
            "this test requires python3 + pytest"
        );
        let command = k8s_job_runner::K8sJobSandboxRunner::detect_shell_test_cmd(&bundle);
        let out = Command::new("sh")
            .arg("-c")
            .arg(&command)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "pytest saw 1 failure, selected command reports: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[sqlx::test]
    async fn disabled_auto_heal_never_opens_workspace_for_a_regression(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_policy(&models::PolicyConfig {
            auto_heal_regression: false,
            auto_retry_flake: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let outcome = f
            .healer
            .heal_failed_pipeline(42, 23, Some(14), Some(3), "gitlab-webhook")
            .await;
        let row = f.db.list_ci_heals(Some(42), 1).await.unwrap().remove(0);
        assert_eq!(row.triage["category"], "code_regression");
        assert!(
            outcome.is_ok() && row.status != "running",
            "unavailable workspace reached despite disabled auto-healing: {:?}, saved status={}",
            outcome.err(),
            row.status
        );
    }
    #[sqlx::test]
    async fn disabled_retry_does_not_turn_flake_into_coding_job(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_policy(&models::PolicyConfig {
            auto_heal_regression: true,
            auto_retry_flake: false,
            ..Default::default()
        })
        .await
        .unwrap();
        let outcome = f
            .healer
            .heal_failed_pipeline(42, 22, Some(13), Some(3), "gitlab-webhook")
            .await;
        let row = f.db.list_ci_heals(Some(42), 1).await.unwrap().remove(0);
        assert_eq!(row.triage["category"], "infra_flake");
        assert!(
            outcome.is_ok() && row.status != "running",
            "unexpected workspace attempt for a flake: {:?}, saved status={}",
            outcome.err(),
            row.status
        );
    }
    #[sqlx::test]
    async fn new_release_starts_with_its_own_breach_count(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.slo
            .save_config(SloConfig {
                auto_rollback_enabled: false,
                ..Default::default()
            })
            .await
            .unwrap();
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        let first = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(first[0]["consecutive_breaches"], 1);
        f.db.save_release(&release(1, "superseded")).await.unwrap();
        f.db.save_release(&release(2, "healthy")).await.unwrap();
        let next = f.slo.evaluate_all(false).await.unwrap();
        assert_eq!(next[0]["release_id"], "rev2");
        assert_eq!(next[0]["consecutive_breaches"], 1);
    }
    #[sqlx::test]
    async fn old_live_revision_stays_visible_after_sixty_previews(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        for n in 2..=61 {
            let mut r = release(n, "destroyed");
            r.environment = "preview".into();
            r.namespace = "preview".into();
            r.deployment_name = format!("team-mr-{n}");
            f.db.save_release(&r).await.unwrap();
        }
        assert_eq!(f.slo.evaluate_all(false).await.unwrap().len(), 1);
    }
    #[sqlx::test]
    async fn release_without_mr_uses_actual_diff_not_tree(pool: sqlx::PgPool) {
        let f = Fixture::new(pool).await;
        f.db.save_release(&release(1, "healthy")).await.unwrap();
        let row =
            f.cd.create_and_maybe_deploy(42, "staging", "main", None, None, "success", "qa", false)
                .await
                .unwrap();
        // The fixture tree contains three files, but the diff contains only actual.py.
        assert_eq!(row.decision["changed_files"], json!(["actual.py"]));
    }
    #[test]
    fn production_source_runner_rejects_a_crashing_entrypoint() {
        let dir = tempdir().unwrap();
        let code = deployer::runner_source()
            .replace("Path(\"/app\")", "Path('bundle')")
            .replace("Path(\"/tmp/shipwright-app\")", "Path('staged')");
        assert!(code.contains("Path('bundle')") && code.contains("Path('staged')"));
        std::fs::create_dir(dir.path().join("bundle")).unwrap();
        let app = json!({"app.py":"raise RuntimeError('fixture startup error')\n"});
        std::fs::write(
            dir.path().join("bundle/_shipwright_bundle.json"),
            app.to_string(),
        )
        .unwrap();
        // Capture the runner's real /health handler directly, without opening a port.
        let prelude = r#"
import io, socketserver
class Capture:
    def __init__(self, addr, handler):
        self.handler = handler
    def __enter__(self):
        return self
    def __exit__(self, *args):
        pass
    def serve_forever(self):
        request = self.handler.__new__(self.handler)
        request.path = '/health'
        request.wfile = io.BytesIO()
        request.send_response = lambda s: print('probe_status', s)
        request.send_header = lambda *a: None
        request.end_headers = lambda: None
        request.do_GET()
socketserver.TCPServer = Capture
"#;
        std::fs::write(dir.path().join("runner.py"), format!("{prelude}\n{code}")).unwrap();
        let out = Command::new("python3")
            .args(["-IB", "runner.py"])
            .env("SHIPWRIGHT_ENV", "production")
            .env("PORT", "8000")
            .env("SHIPWRIGHT_PROJECT", "fixture")
            .env("SHIPWRIGHT_COMMIT_SHA", SHA)
            .current_dir(dir.path())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            !text.contains("probe_status 200"),
            "runner reported healthy:\n{text}"
        );
    }
}

#[test]
fn review_coverage_counts_only_complete_files() {
    use serde_json::json;
    let cases = [
        json!({"new_path":"renamed","old_path":"orig","renamed_file":true,"changes":0}),
        json!({"new_path":"long","diff":"文本".repeat(1501)}),
        json!({"new_path":"binary","diff":"Binary files old and new differ"}),
        json!({"new_path":"partial","collapsed":true,"diff":"+"}),
        json!({"new_path":"missing"}),
        json!({"new_path":"other","diff":"测".repeat(3000)}),
    ];
    let (files, text, coverage) = reviewer::format_mr_diffs(&cases);
    assert_eq!(files.len(), 6);
    assert!(text.contains("Renamed from orig"));
    assert!(text.len() <= 16_000);
    assert_eq!(coverage["included"], 1);
    assert_eq!(coverage["complete"], false);
    for (i, reason) in [
        "truncated",
        "binary",
        "truncated",
        "missing_patch",
        "budget",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(coverage["omitted"][i]["reason"], *reason);
    }
    assert_eq!(reviewer::format_mr_diffs(&[]).2["complete"], false);
    assert_eq!(reviewer::format_mr_diffs(&cases[0..1]).2["complete"], true);
}

#[sqlx::test]
async fn github_pull_request_and_actions(pool: sqlx::PgPool) -> anyhow::Result<()> {
    use axum::{
        http::{Method, Uri},
        Json, Router,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let app=Router::new().fallback(move |method:Method,uri:Uri,body:axum::body::Bytes|{
      let log=log.clone();
      async move{
        let path=uri.path().strip_prefix("/repos/demo/widget").unwrap().to_owned();
        let data=serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
        log.lock().unwrap().push((method.clone(),path.clone(),data));
        let pull=json!({"number":9,"state":"open","user":{"login":"reviewer_qa"},"changed_files":1,"head":{"ref":"work","repo":{"id":91},"sha":"abc"},"base":{"ref":"main","repo":{"id":91}}});
        Json(match (method.as_str(),path.as_str()){
            ("GET","")=>json!({"id":91,"full_name":"demo/widget","name":"widget"}),
            ("GET","/hooks")=>json!([]),
            ("POST","/hooks")=>json!({"id":25}),
            ("GET","/pulls")=>{
                let query=uri.query().unwrap();
                assert!(query.contains("state=open&per_page=100"));
                if query.ends_with("&page=1") {
                    let mut other=pull;
                    other["head"]["sha"]=json!("unrelated");
                    json!(vec![other;100])
                } else {
                    assert!(query.ends_with("&page=2"));
                    json!([pull])
                }
            },
            ("PUT","/pulls/9/merge")=>json!({"merged":true,"sha":"merged_sha"}),
            ("GET","/pulls/9")|("POST","/pulls")=>pull,
            ("GET","/pulls/9/files")=>json!([{"filename":"new","previous_filename":"old","status":"renamed","patch":"@@ changed"}]),
            ("GET","/commits/abc")=>json!({"sha":"abc","commit":{"tree":{"sha":"base"}}}),
            ("POST","/git/trees")=>json!({"sha":"tree"}),
            ("POST","/git/commits")=>json!({"sha":"commit"}),
            ("POST","/git/refs"|"/statuses/abc"|"/issues/9/comments")=>json!({"id":42}),
            ("GET","/actions/runs")=>json!({"workflow_runs":[{"id":11,"workflow_id":1,"head_sha":"abc","conclusion":"failure"},{"id":12,"workflow_id":2,"head_sha":"abc","conclusion":"success"}]}),
            ("GET","/actions/runs/11")=>json!({"head_repository":{"id":91},"head_sha":"abc","head_branch":"work"}),
            ("GET","/actions/runs/11/jobs")=>json!({"jobs":[{"id":70,"conclusion":"failure"}]}),
            _=>panic!("unexpected GitHub endpoint {method} {path}")
        })
      }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    sqlx::query("INSERT INTO git_providers(id,kind,name,api_url,token,webhook_secret,created_at,updated_at) VALUES('gh','github','GH',$1,'fixture','fixture','now','now')").bind(url).execute(&pool).await?;
    let pid = github::Github::connect(&pool, "gh", "demo/widget").await?;
    assert_eq!(
        pid,
        github::Github::connect(&pool, "gh", "demo/widget").await?
    );
    assert!(pid >= github::FIRST);
    let g = github::Github::load(&pool, pid).await?;
    assert_eq!(g.project().await?["id"], pid);
    assert_eq!(g.hook("https://fixture.example").await?["id"], 25);
    let p = g.pull(9, true).await?;
    assert_eq!(p["changes"][0]["old_path"], "old");
    assert_eq!(p["author"]["username"], "reviewer_qa");
    let matches = g.matching_pulls("abc").await?;
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["iid"], 9);
    // pull(files=true) already fetched the head twice to check for a concurrent push.
    let before_merge = requests.lock().unwrap().len();
    let confirmed = g.merge(9, "abc", None).await?;
    assert_eq!(confirmed["state"], "merged");
    assert_eq!(confirmed["merge_commit_sha"], "merged_sha");
    {
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), before_merge + 1);
        assert_eq!(calls[before_merge].0, Method::PUT);
        assert_eq!(calls[before_merge].1, "/pulls/9/merge");
    }
    assert_eq!(p["fork"], false);
    assert_eq!(g.gate("abc").await?["status"], "failed");
    assert_eq!(g.jobs(11).await?[0]["commit"]["id"], "abc");
    g.write(
        "work",
        "abc",
        "fix",
        vec![json!({"file_path":"file","action":"update","content":"test"})],
    )
    .await?;
    assert_eq!(
        g.create(json!({"head":"work","base":"main","title":"fix"}))
            .await?["iid"],
        9
    );
    g.post("/issues/9/comments", json!({"body":"review"}))
        .await?;
    g.status("abc", "failed", "gate", "blocked", None).await?;
    server.abort();
    let rows = requests.lock().unwrap();
    assert!(rows
        .iter()
        .any(|(_, p, b)| p == "/statuses/abc" && b["state"] == "failure"));
    assert!(rows.iter().any(|(_, p, b)| p == "/git/refs"
        && b["sha"] == "commit"
        && b["ref"] == "refs/heads/work"));
    assert!(rows.iter().any(|(_, p, b)| p == "/hooks"
        && b["config"]["url"] == "https://fixture.example/webhooks/github?provider=gh"));
    Ok(())
}
