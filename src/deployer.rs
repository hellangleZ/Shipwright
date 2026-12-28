use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Config;
use crate::db::Database;
use crate::decision_gate::DecisionGateService;
use crate::gitlab::GitLabClient;
use crate::k8s::{slugify_k8s, K8sClient};
use crate::memory::MemoryService;
use crate::models::{new_id, ReleaseRecord};

const BOOTSTRAP_RUNNER_PY: &str = r#"import http.server, importlib.util, json, os, socketserver, sys
from pathlib import Path

SRC_DIR = Path("/app")
APP_DIR = Path("/tmp/shipwright-app")
APP_DIR.mkdir(parents=True, exist_ok=True)
PORT = int(os.environ.get("PORT", "8000"))
COMMIT_SHA = os.environ.get("SHIPWRIGHT_COMMIT_SHA", "unknown")
ENV_NAME = os.environ.get("SHIPWRIGHT_ENV", "staging")
PROJECT = os.environ.get("SHIPWRIGHT_PROJECT", "app")

bundle = SRC_DIR / "_shipwright_bundle.json"
if not bundle.is_file():
    raise RuntimeError("missing source bundle")
if bundle.is_file():
    files = json.loads(bundle.read_text(encoding="utf-8"))
    for rel, content in files.items():
        if rel.startswith("/") or ".." in Path(rel).parts:
            raise ValueError("invalid path")
        dst = APP_DIR / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(content, encoding="utf-8")

if not files:
    raise RuntimeError("empty snapshot")
sys.path.insert(0, str(APP_DIR))

for candidate in ("server.py", "app.py", "main.py", "app/server.py", "app/main.py"):
    fpath = APP_DIR / candidate
    if fpath.is_file():
        spec = importlib.util.spec_from_file_location("repo_entry", str(fpath))
        if spec and spec.loader:
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            if not callable(getattr(mod, "serve", None)):
                raise RuntimeError(f"{candidate} must implement serve(port)")
            mod.serve(PORT)
            raise RuntimeError("serve returned without an active server")

if ENV_NAME != "preview":
    raise RuntimeError("No application entrypoint. Static snapshots are preview-only.")

class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(APP_DIR), **kwargs)

    def do_GET(self):
        route = self.path.split("?")[0]
        if route == "/health":
            body = json.dumps({"status": "ok", "project": PROJECT, "environment": ENV_NAME, "commit_sha": COMMIT_SHA}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if route == "/version":
            body = json.dumps({"project": PROJECT, "environment": ENV_NAME, "commit_sha": COMMIT_SHA}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if route in ("/", "") and not (APP_DIR / "index.html").is_file():
            files = sorted(str(p.relative_to(APP_DIR)) for p in APP_DIR.rglob("*") if p.is_file())
            html = (
                f"<!doctype html><html><head><meta charset='utf-8'><title>{PROJECT} ({ENV_NAME})</title></head>"
                f"<body style='font-family:system-ui;max-width:720px;margin:40px auto;background:#0f172a;color:#e2e8f0;padding:24px'>"
                f"<h1>{PROJECT}</h1><p>Environment: <b>{ENV_NAME}</b> | Commit: <code>{COMMIT_SHA[:12]}</code></p>"
                f"<p>Running inside isolated Kubernetes Pod managed by Shipwright v4.</p>"
                f"<h3>Snapshot Files ({len(files)})</h3><ul>"
                + "".join(f"<li><code>{f}</code></li>" for f in files[:30])
                + "</ul></body></html>"
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(html)))
            self.end_headers()
            self.wfile.write(html)
            return
        super().do_GET()

socketserver.TCPServer.allow_reuse_address = True
with socketserver.TCPServer(("0.0.0.0", PORT), Handler) as httpd:
    print(f"[shipwright-runner] serving {PROJECT}@{COMMIT_SHA[:12]} ({ENV_NAME}) on :{PORT}", flush=True)
    httpd.serve_forever()
"#;

#[derive(Clone, Serialize, Deserialize)]
struct Manifest {
    sha: String,
    image: String,
    port: i64,
    probe: String,
    bundle: Option<Value>,
}
impl Manifest {
    fn command(&self) -> Option<Vec<&'static str>> {
        self.bundle
            .as_ref()
            .map(|_| vec!["python3", "/app/_shipwright_runner.py"])
    }
}

pub struct CdDeployerService {
    cfg: Config,
    db: Arc<Database>,
    gitlab: Arc<GitLabClient>,
    k8s: Arc<K8sClient>,
    memory: Arc<MemoryService>,
    decision_gate: Arc<DecisionGateService>,
}

impl CdDeployerService {
    pub fn new(
        cfg: Config,
        db: Arc<Database>,
        gitlab: Arc<GitLabClient>,
        k8s: Arc<K8sClient>,
        memory: Arc<MemoryService>,
        decision_gate: Arc<DecisionGateService>,
    ) -> Self {
        Self {
            cfg,
            db,
            gitlab,
            k8s,
            memory,
            decision_gate,
        }
    }

    pub fn namespace_for(&self, env: &str) -> &str {
        match env {
            "preview" => &self.cfg.k8s_preview_namespace,
            "production" => &self.cfg.k8s_prod_namespace,
            _ => &self.cfg.k8s_staging_namespace,
        }
    }

    pub fn deployment_name_for(
        &self,
        project_path: &str,
        env: &str,
        mr_iid: Option<i64>,
    ) -> String {
        let base = slugify_k8s(&project_path.replace('/', "-"), 34);
        if env == "preview" {
            if let Some(iid) = mr_iid {
                return slugify_k8s(&format!("{base}-mr-{iid}"), 48);
            }
        }
        slugify_k8s(&format!("{base}-{env}"), 48)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_and_maybe_deploy(
        &self,
        gitlab_project_id: i64,
        environment: &str,
        git_ref: &str,
        commit_sha: Option<&str>,
        mr_iid: Option<i64>,
        _ci_status: &str,
        actor: &str,
        promoting: bool,
    ) -> Result<ReleaseRecord> {
        let record = self
            .evaluate_release(
                gitlab_project_id,
                environment,
                git_ref,
                commit_sha,
                mr_iid,
                actor,
                promoting,
            )
            .await?;
        if record.status == "waiting_approval" {
            let (kind, m) = if promoting {
                let current = record
                    .previous_release_id
                    .as_deref()
                    .context("missing candidate baseline")?;
                ("promotion", self.candidate(current).await?)
            } else {
                ("deploy", self.manifest(&record, false).await?)
            };
            return self.request_approval(record, actor, kind, None, m).await;
        }
        let (r, operation) = self
            .db
            .reserve_release(record, actor, promoting, None)
            .await?;
        let Some(op) = operation else {
            self.db
                .add_audit(
                    actor,
                    &format!("release.{}", r.status),
                    &r.id,
                    json!({"release_id":r.id,"pipeline":r.decision["pipeline_id"]}),
                )
                .await;
            return Ok(r);
        };
        self.rollout(r, actor, &op, None, promoting).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_release(
        &self,
        pid: i64,
        environment: &str,
        git_ref: &str,
        commit_sha: Option<&str>,
        mr_iid: Option<i64>,
        actor: &str,
        promoting: bool,
    ) -> Result<ReleaseRecord> {
        ensure!(
            matches!(environment, "staging" | "production" | "preview"),
            "invalid environment"
        );
        let repo = self
            .db
            .get_repository_by_gitlab_id(pid)
            .await?
            .context("repository is not connected")?;
        let project_path = repo.path_with_namespace.clone();
        let namespace = self.namespace_for(environment).to_string();
        let deployment_name = self.deployment_name_for(&project_path, environment, mr_iid);
        let prev = self
            .db
            .current_for(pid, &namespace, &deployment_name)
            .await?;
        let policy = self.db.get_policy().await?;
        let obj = self
            .gitlab
            .get_commit(pid, commit_sha.unwrap_or(git_ref))
            .await?;
        let sha = full_sha(&obj)?;
        if let Some(expected) = commit_sha {
            ensure!(
                sha.starts_with(expected),
                "GitLab returned a different commit"
            );
        }
        let pipeline = self.gitlab.pipeline_for_sha(pid, &sha).await?;
        let ci = pipeline["status"].as_str().unwrap_or("unknown");
        let changes = if let Some(iid) = mr_iid {
            let mr = self.gitlab.get_merge_request_changes(pid, iid).await?;
            ensure!(
                mr["sha"] == sha && !matches!(mr["state"].as_str(), Some("closed" | "merged")),
                "MR moved or closed"
            );
            if mr["overflow"] == true {
                None
            } else {
                mr["changes"].as_array().cloned()
            }
        } else {
            self.gitlab
                .changes_for_sha(pid, prev.as_ref().map(|p| p.commit_sha.as_str()), &sha)
                .await
                .ok()
        };
        let mut files = vec![];
        let (_, excerpt, coverage) =
            crate::reviewer::format_mr_diffs(changes.as_deref().unwrap_or_default());
        for ch in changes.as_deref().unwrap_or_default() {
            for p in [ch["new_path"].as_str(), ch["old_path"].as_str()]
                .into_iter()
                .flatten()
            {
                if !files.iter().any(|x| x == p) {
                    files.push(p.to_owned())
                }
            }
        }
        let known = coverage["complete"] == true && !files.is_empty();
        let impact = self
            .memory
            .retrieve_impact_context(pid, &excerpt, &files)
            .await;
        let mut decision = self
            .decision_gate
            .evaluate_change_risk(
                &project_path,
                environment,
                git_ref,
                &sha,
                &files,
                &excerpt,
                ci,
                &impact["graph"],
                impact["similar_incidents"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            )
            .await;
        decision["ci_status"] = json!(ci);
        decision["pipeline_id"] = pipeline["id"].clone();
        decision["diff_known"] = json!(known);
        decision["coverage"] = coverage;
        let blocked = decision["blocked"].as_bool().unwrap_or(true)
            || (policy.block_on_failed_ci && matches!(ci, "failed" | "canceled"));
        let pending = ci != "success"
            || !known
            || (decision["requires_approval"] != false
                && !(environment == "preview" && policy.auto_preview_mr));
        if ci != "success" || !known {
            if let Some(reasons) = decision["reasons"].as_array_mut() {
                if ci != "success" {
                    reasons.push(json!(crate::localized!(
                        "CI {ci}，部署前必须取得成功流水线",
                        "CI is {ci}. A successful run is required."
                    )))
                }
                if !known {
                    reasons.push(json!(crate::language::t(
                        "无法确认完整提交差异，需人工核对",
                        "The full diff is unavailable. Review the changes manually."
                    )))
                }
            }
            decision["requires_approval"] = json!(true);
            if !blocked {
                decision["verdict"] = json!("requires_approval");
            }
        }
        ensure!(
            !promoting || (ci == "success" && known && !blocked),
            "canary promotion blocked by CI or incomplete evidence"
        );
        let (status, approval) = if blocked {
            ("blocked", "rejected")
        } else if pending {
            ("waiting_approval", "pending")
        } else {
            ("deploying", "not_required")
        };
        decision["requested_by"] = json!(actor);
        let record = ReleaseRecord {
            id: new_id("rel"),
            repo_id: Some(repo.id),
            gitlab_project_id: pid,
            project_path,
            environment: environment.into(),
            git_ref: git_ref.into(),
            commit_sha: sha,
            mr_iid,
            namespace,
            service_name: deployment_name.clone(),
            deployment_name,
            configmap_name: String::new(),
            revision: 0,
            previous_release_id: prev.map(|r| r.id),
            preview_url: None,
            status: status.into(),
            decision,
            approval_status: approval.into(),
            approved_by: None,
            approval_comment: None,
            smoke_result: json!({}),
            pod_status: json!({}),
            rollback_reason: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        Ok(record)
    }

    // Store the full payload only in the artifact table. APIs expose a compact approval summary.
    async fn request_approval(
        &self,
        mut r: ReleaseRecord,
        actor: &str,
        kind: &str,
        weight: Option<i64>,
        mut m: Manifest,
    ) -> Result<ReleaseRecord> {
        use sha2::{Digest, Sha256};
        ensure!(m.sha == r.commit_sha, "approval target changed");
        let reference = m.image.clone();
        m.image = self
            .k8s
            .pin_image(&m.image)
            .await
            .context(crate::language::t(
                "审批需要固定镜像，请检查镜像仓库或配置 image@sha256 摘要",
                "Approval needs an immutable image. Check the registry or configure image@sha256.",
            ))?;
        let candidate = if kind == "promotion" {
            let stable = self
                .db
                .release(
                    r.previous_release_id
                        .as_deref()
                        .context("missing baseline")?,
                )
                .await?;
            stable.smoke_result["canary"]["canary_deployment"].clone()
        } else {
            Value::Null
        };
        let manifest = serde_json::to_value(&m)?;
        r.decision["plan"] = json!({"kind":kind,"reference":reference,"image":m.image,"port":m.port,"probe":m.probe,
            "weight_pct":weight,"candidate":candidate,"ref":r.git_ref,"mr_iid":r.mr_iid,
            "fingerprint":hex::encode(Sha256::digest(serde_json::to_vec(&manifest)?))});
        let (saved, _) = self
            .db
            .reserve_release(r, actor, false, Some(&manifest))
            .await?;
        self.db
            .add_audit(
                actor,
                "release.waiting_approval",
                &saved.id,
                json!({"plan":saved.decision["plan"]}),
            )
            .await;
        Ok(saved)
    }

    pub async fn approve_and_deploy(
        &self,
        id: &str,
        actor: &str,
        comment: &str,
    ) -> Result<ReleaseRecord> {
        let mut r = self.db.release(id).await?;
        ensure!(r.status == "waiting_approval", "release not pending");
        ensure!(
            self.gitlab
                .pipeline_for_sha(r.gitlab_project_id, &r.commit_sha)
                .await?["status"]
                == "success",
            "CI is not successful for this SHA"
        );
        if let Some(iid) = r.mr_iid {
            let mr = self
                .gitlab
                .get_merge_request(r.gitlab_project_id, iid)
                .await?;
            ensure!(
                mr["sha"] == r.commit_sha && mr["state"] == "opened",
                "MR moved or closed"
            );
        }
        let draft = self.db.draft_manifest(&r.id).await?;
        let plan = &r.decision["plan"];
        let start = plan["kind"] == "canary";
        let promotion = plan["kind"] == "promotion";
        let mut target = if promotion {
            let base = self
                .db
                .release(
                    r.previous_release_id
                        .as_deref()
                        .context("missing baseline")?,
                )
                .await?;
            self.verified_candidate(&base).await?
        } else {
            self.manifest(&r, false).await?
        };
        let same_reference = plan["reference"] == target.image;
        if same_reference {
            target.image = self.k8s.pin_image(&target.image).await?;
        }
        if !same_reference || draft != serde_json::to_value(&target)? || target.sha != r.commit_sha
        {
            self.db.expire_request(id, "manifest_changed").await?;
            anyhow::bail!(
                "{}",
                crate::language::t(
                    "镜像或部署配置已变更，请重新申请",
                    "The release manifest changed. Request approval again."
                )
            )
        }
        let approved: Manifest = serde_json::from_value(draft)?;
        let mut stable = None;
        if start {
            let live = self
                .db
                .release(
                    r.previous_release_id
                        .as_deref()
                        .context("missing baseline")?,
                )
                .await?;
            self.check_canary(&live, &approved).await?;
            stable = Some(live);
        }
        r.approval_comment = Some(comment.into());
        let kind = if start {
            "approve_canary"
        } else if promotion {
            "approve_promotion"
        } else {
            "approve"
        };
        let op = self.db.claim_operation(&r, kind, actor).await?;
        self.db
            .add_audit(
                actor,
                "release.approved",
                id,
                json!({"comment":comment,"sha":r.commit_sha}),
            )
            .await;
        if let Some(live) = stable {
            let weight = plan["weight_pct"]
                .as_i64()
                .filter(|v| (1..100).contains(v))
                .context("invalid approved weight")?;
            return self
                .launch_canary(live, &r.git_ref, weight, actor, approved, op)
                .await;
        }
        let result = self.rollout(r, actor, &op, None, promotion).await?;
        if promotion {
            return self.finish_promotion(&result, actor).await;
        }
        Ok(result)
    }
    pub async fn reject_release(
        &self,
        id: &str,
        actor: &str,
        comment: &str,
    ) -> Result<ReleaseRecord> {
        let r=sqlx::query_as("UPDATE releases SET status='blocked',approval_status='rejected',approved_by=$2,approval_comment=$3,updated_at=$4
            WHERE id=$1 AND status='waiting_approval' RETURNING *")
           .bind(id).bind(actor).bind(comment).bind(crate::models::now_iso()).fetch_one(&self.db.pool).await?;
        self.db
            .add_audit(actor, "release.rejected", id, json!({"comment":comment}))
            .await;
        Ok(r)
    }

    pub async fn rollback_release(
        &self,
        id: &str,
        reason: &str,
        actor: &str,
        target: Option<&str>,
    ) -> Result<Value> {
        let current = self.db.release(id).await?;
        let tid = target
            .or(current.previous_release_id.as_deref())
            .context("no previous verified revision")?;
        let t = self.db.release(tid).await?;
        ensure!(
            t.gitlab_project_id == current.gitlab_project_id
                && t.namespace == current.namespace
                && t.deployment_name == current.deployment_name
                && t.environment == current.environment
                && t.revision < current.revision
                && t.status == "superseded"
                && t.smoke_result["ok"] == true
                && valid_sha(&t.commit_sha),
            "target is not a verified predecessor of this deployment"
        );
        if t.environment == "production" || actor == "slo-watchdog" {
            ensure!(
                self.db.artifact(&t.id).await?.is_some(),
                "immutable rollback snapshot unavailable"
            );
        }
        let op = self.db.claim_operation(&current, "rollback", actor).await?;
        let restored = self
            .rollout(t, actor, &op, Some((id, reason)), false)
            .await?;
        let rolled = self.db.release(id).await?;
        let files: Vec<String> =
            serde_json::from_value(current.decision["changed_files"].clone()).unwrap_or_default();
        let incident = self
            .memory
            .record_incident(
                current.gitlab_project_id,
                &current.project_path,
                &format!("Rollback {} #{}", current.environment, current.revision),
                &format!("{} restored to {}", id, restored.id),
                reason,
                &format!("Verified {}", restored.commit_sha),
                &files,
            )
            .await;
        let incident = match incident {
            Ok(i) => Some(i),
            Err(e) => {
                tracing::error!(error=%e,"incident persistence failed after verified recovery");
                None
            }
        };
        self.db.add_audit(actor,"release.rolled_back",id,json!({"restored_release_id":restored.id,"reason":reason,"incident":incident.as_ref().map(|i|&i.id)})).await;
        Ok(
            json!({"rolled_back_release":rolled,"restored_release":restored,"incident_recorded":incident}),
        )
    }
    pub async fn destroy_preview(&self, id: &str, actor: &str) -> Result<ReleaseRecord> {
        let r = self.db.release(id).await?;
        ensure!(r.environment == "preview", "only previews can be destroyed");
        if r.status == "destroyed" {
            return Ok(r);
        }
        let op = self.db.claim_operation(&r, "destroy", actor).await?;
        if let Err(e) = self
            .k8s
            .delete_deployment_and_service(&r.namespace, &r.deployment_name)
            .await
        {
            self.db
                .finish_failure(&op, &r, &e.to_string(), true)
                .await?;
            return Err(e);
        }
        let saved = self.db.finish_destroy(&op, &r).await?;
        self.db
            .add_audit(
                actor,
                "preview.destroyed",
                id,
                json!({"deployment":r.deployment_name}),
            )
            .await;
        Ok(saved)
    }

    pub async fn refresh_live_status(&self, id: &str) -> Result<ReleaseRecord> {
        let r = self.db.release(id).await?;
        ensure!(
            matches!(r.status.as_str(), "healthy" | "degraded" | "live"),
            "release is not active"
        );
        let (port, hp) = self.probe_config(&r).await?;
        let (pods, mut smoke, verified) = tokio::join!(
            self.k8s.get_pods_and_logs(&r.namespace, &r.deployment_name),
            self.k8s
                .probe_service_http(&r.namespace, &r.service_name, &hp),
            self.k8s.verify_target(
                &r.namespace,
                &r.deployment_name,
                &r.commit_sha,
                port,
                &hp,
                false
            )
        );
        let verified = async {
            let digest = verified?;
            if let Some(manifest) = self.db.artifact(&r.id).await? {
                ensure!(manifest["image"] == digest, "unexpected image digest");
            } else {
                ensure!(
                    r.smoke_result["needs_reconciliation"] != true,
                    "cannot verify a disputed legacy release without an image snapshot"
                );
            }
            if r.smoke_result["canary"]["active"] == true {
                ensure!(
                    r.smoke_result["needs_reconciliation"] != true,
                    "verify canary routing before reconciling the stable release"
                );
            } else {
                self.k8s
                    .verify_service(&r.namespace, &r.service_name, port)
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(e) = verified {
            smoke["ok"] = json!(false);
            smoke["target_error"] = json!(e.to_string());
        }
        self.db.record_probe(&r, smoke, pods).await
    }
    pub async fn probe_config(&self, r: &ReleaseRecord) -> Result<(i64, String)> {
        if let Some(val) = self.db.artifact(&r.id).await? {
            let manifest: Manifest = serde_json::from_value(val)?;
            return Ok((manifest.port, manifest.probe));
        }
        let repo = self
            .db
            .get_repository_by_gitlab_id(r.gitlab_project_id)
            .await?
            .context("repository missing")?;
        Ok((repo.deploy_port, repo.health_path))
    }

    async fn manifest(&self, r: &ReleaseRecord, legacy_rollback: bool) -> Result<Manifest> {
        let repo = self
            .db
            .get_repository_by_gitlab_id(r.gitlab_project_id)
            .await?
            .context("repository missing")?;
        let sha = r.commit_sha.clone();
        let mut port = repo.deploy_port;
        let probe = repo.health_path;
        let mut image = repo.deploy_image.filter(|s| !s.trim().is_empty());
        if legacy_rollback {
            ensure!(
                r.environment == "staging" && image.is_none(),
                "legacy release lacks a verified image snapshot"
            );
        }
        if image.is_none() {
            for file in [
                "helm/values.yaml",
                "chart/values.yaml",
                "charts/values.yaml",
            ] {
                let raw = match self
                    .gitlab
                    .get_raw_file(r.gitlab_project_id, file, &sha)
                    .await
                {
                    Ok(v) => v,
                    Err(e) if e.to_string().contains("HTTP 404") => continue,
                    Err(e) => return Err(e),
                };
                let values: Value = serde_yaml::from_str(&raw)?;
                if let Some(name) = values["image"]["repository"].as_str() {
                    let tag = &values["image"]["tag"];
                    let tag = tag
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| tag.as_i64().map(|n| n.to_string()))
                        .context("missing Helm image tag")?;
                    image = Some(format!("{name}:{tag}"));
                    port = values["containerPort"]
                        .as_i64()
                        .or_else(|| values["service"]["port"].as_i64())
                        .unwrap_or(port);
                    break;
                }
            }
        }
        ensure!(
            (1..=65535).contains(&port) && probe.starts_with('/'),
            "invalid port or health path"
        );
        let (image, bundle) = if let Some(image) = image {
            (
                image
                    .replace("{sha}", &sha)
                    .replace("{short_sha}", &sha[..8]),
                None,
            )
        } else {
            ensure!(
                !legacy_rollback,
                "could not reconstruct a historical Helm image"
            );
            let bundle = self.snapshot(r.gitlab_project_id, &sha).await?;
            (self.cfg.k8s_python_image.clone(), Some(bundle))
        };
        Ok(Manifest {
            sha,
            image,
            port,
            probe,
            bundle,
        })
    }
    async fn snapshot(&self, pid: i64, sha: &str) -> Result<Value> {
        let mut bundle = BTreeMap::new();
        let mut total = BOOTSTRAP_RUNNER_PY.len();
        let tree = self.gitlab.list_tree(pid, sha).await?;
        ensure!(
            !tree.is_empty() && tree.len() <= 400,
            "empty or large source tree, use a built image"
        );
        for item in tree {
            let path = item["path"].as_str().context("missing path")?;
            ensure!(
                !path.starts_with('/')
                    && !path.is_empty()
                    && Path::new(path)
                        .components()
                        .all(|p| matches!(p, std::path::Component::Normal(_))),
                "invalid source path"
            );
            ensure!(item["mode"] != "120000", "symlinks require a built image");
            let raw = self.gitlab.get_raw_file(pid, path, sha).await?;
            ensure!(
                !raw.contains('\u{fffd}') && !raw.contains('\0'),
                "binary source requires a built image"
            );
            total += raw.len();
            ensure!(
                total <= 720000,
                "source bundle too large, use a built image"
            );
            bundle.insert(path.to_string(), raw);
        }
        let encoded = serde_json::to_string(&bundle)?;
        ensure!(
            encoded.len() + BOOTSTRAP_RUNNER_PY.len() <= 800000,
            "encoded bundle too large"
        );
        Ok(json!({"_shipwright_bundle.json":encoded,"_shipwright_runner.py":BOOTSTRAP_RUNNER_PY}))
    }

    async fn mount_bundle(
        &self,
        r: &ReleaseRecord,
        m: &Manifest,
        prefix: &str,
    ) -> Result<Option<String>> {
        let Some(bundle) = &m.bundle else {
            return Ok(None);
        };
        let name = slugify_k8s(
            &format!("{}-{}", &prefix[..prefix.len().min(46)], &new_id("cm")),
            63,
        );
        self.k8s
            .upsert_configmap(&r.namespace, &name, bundle.clone(), &r.deployment_name)
            .await?;
        Ok(Some(name))
    }
    async fn candidate(&self, id: &str) -> Result<Manifest> {
        let val=sqlx::query_scalar::<_,Value>("SELECT manifest FROM canaries WHERE release_id=$1 AND state->>'active'='true' AND state->>'ready'='true' AND coalesce(state->>'cleanup_pending','false')='false'")
            .bind(id).fetch_one(&self.db.pool).await?;
        Ok(serde_json::from_value(val)?)
    }

    async fn rollout(
        &self,
        mut r: ReleaseRecord,
        actor: &str,
        op: &str,
        rollback: Option<(&str, &str)>,
        promotion: bool,
    ) -> Result<ReleaseRecord> {
        let mut applied = false;
        let result: Result<ReleaseRecord> = async {
            let mut m = if rollback.is_none() && r.status == "waiting_approval" {
                serde_json::from_value(self.db.draft_manifest(&r.id).await?)?
            } else if promotion {
                self.candidate(r.previous_release_id.as_deref().context("missing parent")?)
                    .await?
            } else if rollback.is_some() {
                match self.db.artifact(&r.id).await? {
                    Some(v) => serde_json::from_value(v)?,
                    None => self.manifest(&r, true).await?,
                }
            } else {
                self.manifest(&r, false).await?
            };
            ensure!(m.sha == r.commit_sha, "snapshot SHA mismatch");
            self.db.op_valid(op).await?;
            let ns = &r.namespace;
            let name = &r.deployment_name;
            self.k8s.ensure_namespace(ns).await?;
            let cm = self.mount_bundle(&r, &m, name).await?;
            self.db.op_valid(op).await?;
            // A connection can drop after the API server has accepted the write.
            applied = true;
            self.k8s
                .upsert_deployment(
                    ns,
                    name,
                    &r.environment,
                    &m.image,
                    m.port,
                    &m.probe,
                    &m.sha,
                    r.revision,
                    cm.as_deref(),
                    m.command(),
                    &r.project_path,
                )
                .await?;
            self.db.op_valid(op).await?;
            self.k8s
                .upsert_service(ns, &r.service_name, &r.environment, m.port)
                .await?;
            let ready = self.k8s.wait_deployment_ready(ns, name, 90).await;
            ensure!(
                ready["ready"] == true && ready["commit_sha"].as_str().is_none_or(|s| s == m.sha),
                "rollout not ready or superseded: {ready}"
            );
            let (pods, mut smoke, digest) = tokio::join!(
                self.k8s.get_pods_and_logs(ns, name),
                self.k8s.probe_service_http(ns, &r.service_name, &m.probe),
                self.k8s
                    .verify_target(ns, name, &m.sha, m.port, &m.probe, false)
            );
            let digest = digest?;
            self.k8s.verify_service(ns, &r.service_name, m.port).await?;
            if let Some((_, expected)) = m.image.split_once('@') {
                ensure!(digest.ends_with(expected), "image digest mismatch");
            }
            m.image = digest;
            ensure!(smoke["ok"] == true, "configured health probe failed");
            smoke["rollout"] = ready;
            smoke["image"] = json!(m.image);
            r.smoke_result = smoke;
            r.pod_status = pods;
            r.configmap_name = cm.unwrap_or_default();
            r.preview_url = Some(format!("/previews/{}/{}/", ns, r.service_name));
            self.db
                .activate(op, &r, &serde_json::to_value(&m)?, rollback, promotion)
                .await
        }
        .await;
        let saved = match result {
            Ok(saved) => saved,
            Err(e) => {
                self.db
                    .finish_failure(op, &r, &e.to_string(), applied)
                    .await?;
                self.db
                    .add_audit(
                        actor,
                        "release.failed",
                        &r.id,
                        json!({"operation":op,"error":e.to_string()}),
                    )
                    .await;
                return Err(e);
            }
        };
        self.db.add_audit(actor,if rollback.is_some(){"release.restored"}else{"release.deployed"},&saved.id,
            json!({"release_id":saved.id,"commit_sha":saved.commit_sha,"status":saved.status,"operation":op})).await;
        if saved.environment == "preview" && rollback.is_none() {
            if let Some(iid) = saved.mr_iid {
                let url = format!(
                    "{}{}",
                    self.cfg.public_base_url.trim_end_matches('/'),
                    saved.preview_url.as_deref().unwrap_or_default()
                );
                let _ = self
                    .gitlab
                    .comment_merge_request(
                        saved.gitlab_project_id,
                        iid,
                        &crate::localized!(
                            "Shipwright 预览环境 [{}]({url}) 已就绪",
                            "Shipwright preview [{}]({url}) · healthy",
                            &saved.commit_sha[..12]
                        ),
                    )
                    .await;
                let _ = self
                    .gitlab
                    .set_commit_status(
                        saved.gitlab_project_id,
                        &saved.commit_sha,
                        "success",
                        "shipwright/preview",
                        crate::language::t("预览环境已就绪", "Preview ready"),
                        Some(&url),
                    )
                    .await;
            }
        }
        Ok(saved)
    }

    pub async fn start_canary_rollout(
        &self,
        id: &str,
        git_ref: &str,
        weight: i64,
        actor: &str,
    ) -> Result<ReleaseRecord> {
        let r = self.db.release(id).await?;
        ensure!(
            r.environment != "preview"
                && r.status == "healthy"
                && r.smoke_result["canary"]["active"] != true,
            "a healthy staging or production release without an active canary is required"
        );
        ensure!((1..100).contains(&weight), "canary weight must be 1–99");
        let evaluated = self
            .evaluate_release(
                r.gitlab_project_id,
                &r.environment,
                git_ref,
                None,
                None,
                actor,
                false,
            )
            .await?;
        ensure!(
            evaluated.previous_release_id.as_deref() == Some(id)
                && evaluated.decision["ci_status"] == "success"
                && evaluated.status != "blocked",
            "a current release and passing CI are required"
        );
        let m = self.manifest(&evaluated, false).await?;
        self.check_canary(&r, &m).await?;
        if evaluated.status == "waiting_approval" {
            return self
                .request_approval(evaluated, actor, "canary", Some(weight), m)
                .await;
        }
        let op = self.db.claim_operation(&r, "canary_start", actor).await?;
        self.launch_canary(r, git_ref, weight, actor, m, op).await
    }

    async fn check_canary(&self, r: &ReleaseRecord, m: &Manifest) -> Result<()> {
        ensure!(
            r.status == "healthy" && r.environment != "preview" && m.sha != r.commit_sha,
            "invalid candidate or stable target"
        );
        let (port, hp) = self.probe_config(r).await?;
        ensure!(
            m.port == port && m.probe == hp,
            "candidate must use the stable port and probe path"
        );
        Ok(())
    }

    async fn launch_canary(
        &self,
        r: ReleaseRecord,
        git_ref: &str,
        weight: i64,
        actor: &str,
        mut m: Manifest,
        op: String,
    ) -> Result<ReleaseRecord> {
        let id = &r.id;
        let (sha, port, probe) = (m.sha.clone(), m.port, m.probe.clone());
        let dep = format!("sw-c-{}", uuid::Uuid::new_v4().simple());
        let mut state = json!({"active":true,"ready":false,"canary_deployment":dep,"canary_ref":git_ref,"canary_sha":sha,
            "routing":"http","port":port,"weight_pct":weight,"stable_replicas":1,"canary_replicas":1,"started_at":crate::models::now_iso()});
        self.db
            .save_canary(&op, id, &state, &serde_json::to_value(&m)?, None)
            .await?;
        let ns = &r.namespace;
        let name = &r.deployment_name;
        let result: Result<()> = async {
            let cm = self.mount_bundle(&r, &m, &dep).await?;
            state["configmap_name"] = json!(cm);
            self.k8s
                .upsert_canary_deployment(
                    ns,
                    &dep,
                    &dep,
                    &r.environment,
                    &m.image,
                    port,
                    &probe,
                    &sha,
                    1,
                    cm.as_deref(),
                    m.command(),
                    &r.project_path,
                )
                .await?;
            ensure!(
                self.k8s.wait_deployment_ready(ns, &dep, 90).await["ready"] == true,
                "canary not ready"
            );
            let digest = self
                .k8s
                .verify_target(ns, &dep, &sha, port, &probe, true)
                .await?;
            if let Some((_, expected)) = m.image.split_once('@') {
                ensure!(
                    digest.ends_with(expected),
                    "candidate image digest mismatch"
                );
            }
            m.image = digest;
            self.db.op_valid(&op).await?;
            self.k8s
                .traffic(ns, name, &r.environment, &dep, port, Some(weight))
                .await?;
            Ok(())
        }
        .await;
        state["ready"] = json!(result.is_ok());
        if let Err(e) = &result {
            state["active"] = json!(self
                .k8s
                .traffic(ns, name, &r.environment, &dep, port, None)
                .await
                .is_err());
            state["cleanup_pending"] = state["active"].clone();
            state["error"] = json!(e.to_string());
        }
        self.db
            .save_canary(
                &op,
                id,
                &state,
                &serde_json::to_value(&m)?,
                Some(result.is_ok()),
            )
            .await?;
        result?;
        self.db
            .add_audit(actor, "release.canary_started", id, state)
            .await;
        self.db.release(id).await
    }

    async fn verified_candidate(&self, r: &ReleaseRecord) -> Result<Manifest> {
        let id = &r.id;
        let c = &r.smoke_result["canary"];
        let m = self.candidate(id).await?;
        let dep = c["canary_deployment"]
            .as_str()
            .context("missing candidate")?;
        ensure!(
            self.k8s.wait_deployment_ready(&r.namespace, dep, 30).await["ready"] == true,
            "canary no longer ready"
        );
        let digest = self
            .k8s
            .verify_target(
                &r.namespace,
                if c["routing"] == "http" {
                    dep
                } else {
                    &r.deployment_name
                },
                &m.sha,
                m.port,
                &m.probe,
                true,
            )
            .await?;
        ensure!(digest == m.image, "canary digest changed");
        Ok(m)
    }

    pub async fn promote_canary(&self, id: &str, actor: &str) -> Result<ReleaseRecord> {
        let r = self.db.release(id).await?;
        let m = self.verified_candidate(&r).await?;
        let git_ref = r.smoke_result["canary"]["canary_ref"]
            .as_str()
            .context("missing candidate ref")?;
        let promoted = self
            .create_and_maybe_deploy(
                r.gitlab_project_id,
                &r.environment,
                git_ref,
                Some(&m.sha),
                None,
                "",
                actor,
                true,
            )
            .await?;
        if promoted.status == "healthy" {
            return self.finish_promotion(&promoted, actor).await;
        }
        Ok(promoted)
    }

    async fn finish_promotion(
        &self,
        promoted: &ReleaseRecord,
        actor: &str,
    ) -> Result<ReleaseRecord> {
        let id = promoted
            .previous_release_id
            .as_deref()
            .context("missing promotion baseline")?;
        self.cleanup_canary(&promoted.id, actor, true)
            .await
            .context("stable revision switched, retry canary cleanup")?;
        self.db
            .add_audit(
                actor,
                "release.canary_promoted",
                id,
                json!({"new_release_id":promoted.id}),
            )
            .await;
        self.db.release(&promoted.id).await
    }

    pub async fn abort_canary(&self, id: &str, actor: &str) -> Result<ReleaseRecord> {
        self.cleanup_canary(id, actor, false).await
    }
    async fn cleanup_canary(&self, id: &str, actor: &str, promoted: bool) -> Result<ReleaseRecord> {
        let r = self.db.release(id).await?;
        let mut state = r.smoke_result["canary"].clone();
        ensure!(state["active"] == true, "no active canary");
        let dep = state["canary_deployment"]
            .as_str()
            .context("missing canary name")?;
        let op = self.db.claim_operation(&r, "canary_cleanup", actor).await?;
        let result: Result<()> = async {
            if state["routing"] == "http" {
                return self
                    .k8s
                    .traffic(
                        &r.namespace,
                        &r.service_name,
                        &r.environment,
                        dep,
                        state["port"].as_i64().context("missing stable port")?,
                        None,
                    )
                    .await;
            }
            self.k8s.delete_deployment_only(&r.namespace, dep).await?;
            self.k8s
                .scale_deployment(&r.namespace, &r.deployment_name, 1)
                .await?;
            Ok(())
        }
        .await;
        state["active"] = json!(result.is_err());
        state["cleanup_pending"] = json!(result.is_err());
        if result.is_ok() {
            state[if promoted { "promoted" } else { "aborted" }] = json!(true);
        }
        self.db
            .save_canary(&op, id, &state, &json!({}), Some(result.is_ok()))
            .await?;
        result?;
        self.db
            .add_audit(actor, "release.canary_cleaned", id, state)
            .await;
        self.db.release(id).await
    }
}

fn valid_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|c| c.is_ascii_hexdigit())
}
fn full_sha(commit: &Value) -> Result<String> {
    let sha = commit["id"]
        .as_str()
        .context("GitLab returned no commit ID")?;
    ensure!(valid_sha(sha), "GitLab did not resolve a full SHA");
    Ok(sha.to_owned())
}
