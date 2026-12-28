use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Result};
use regex::Regex;
use serde_json::{json, Value};

use crate::a100::A100Gateway;
use crate::coding_agent::CodingAgent;
use crate::db::Database;
use crate::decision_gate::DecisionGateService;
use crate::gitlab::GitLabClient;
use crate::memory::MemoryService;
use crate::models::{new_id, CiHealRecord};
use crate::sandbox::SandboxManager;

const HEAL_AGENT_ROLE: &str = r#"You are an autonomous CI Self-Healing Coding Agent using repository tools.
Diagnose the EXACT root cause of the failing CI job, use read_file/grep_search to inspect the code, apply minimal surgical edits via edit_file, run run_tests until all tests pass, inspect git_diff, and call finish.
Never weaken or delete assertions to hide a real bug in production code unless the test itself has an obvious typo/bug."#;

pub struct CiHealerService {
    db: Arc<Database>,
    a100: Arc<A100Gateway>,
    gitlab: Arc<GitLabClient>,
    memory: Arc<MemoryService>,
    decision_gate: Arc<DecisionGateService>,
    sandbox: Arc<SandboxManager>,
    ansi_re: Regex,
}

impl CiHealerService {
    pub fn new(
        db: Arc<Database>,
        a100: Arc<A100Gateway>,
        gitlab: Arc<GitLabClient>,
        memory: Arc<MemoryService>,
        decision_gate: Arc<DecisionGateService>,
        sandbox: Arc<SandboxManager>,
    ) -> Self {
        Self {
            db,
            a100,
            gitlab,
            memory,
            decision_gate,
            sandbox,
            ansi_re: Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap(),
        }
    }

    pub async fn heal_failed_pipeline(
        &self,
        gitlab_project_id: i64,
        pipeline_id: i64,
        job_id: Option<i64>,
        mut mr_iid: Option<i64>,
        actor: &str,
    ) -> Result<CiHealRecord> {
        let started = Instant::now();
        let proj = self.gitlab.get_project(gitlab_project_id).await?;
        let project_path = proj["path_with_namespace"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let repo = self
            .db
            .get_repository_by_gitlab_id(gitlab_project_id)
            .await?;
        let policy = self.db.get_policy().await?;

        let jobs = self
            .gitlab
            .list_pipeline_jobs(gitlab_project_id, pipeline_id)
            .await?;
        let failed_job = match job_id {
            Some(jid) => jobs.iter().find(|j| j["id"] == jid),
            None => jobs.iter().find(|j| j["status"] == "failed"),
        }
        .ok_or_else(|| anyhow!("Pipeline #{pipeline_id} has no failed jobs to heal"))?;
        if failed_job["status"].as_str() != Some("failed") {
            return Err(anyhow!(
                "Job #{} is '{}', not failed — nothing to heal",
                failed_job["id"].as_i64().unwrap_or(0),
                failed_job["status"].as_str().unwrap_or("unknown")
            ));
        }

        let actual_job_id = failed_job["id"].as_i64().unwrap_or(0);
        let job_name = failed_job["name"].as_str().unwrap_or("ci-job").to_string();
        let git_ref = failed_job["ref"]
            .as_str()
            .unwrap_or_else(|| proj["default_branch"].as_str().unwrap_or("main"))
            .to_string();
        let commit_sha = failed_job["commit"]["id"]
            .as_str()
            .unwrap_or("")
            .to_string();

        if mr_iid.is_none() {
            if let Ok(mrs) = self
                .gitlab
                .matching_merge_requests(gitlab_project_id, &commit_sha)
                .await
            {
                if let Some(m) = mrs
                    .iter()
                    .find(|m| m["source_branch"].as_str() == Some(git_ref.as_str()))
                {
                    mr_iid = m["iid"].as_i64();
                }
            }
        }

        let raw_trace = self
            .gitlab
            .get_job_trace(gitlab_project_id, actual_job_id)
            .await?;
        let clean_trace = self.ansi_re.replace_all(&raw_trace, "").to_string();
        let failure_excerpt: String = clean_trace
            .chars()
            .rev()
            .take(4500)
            .collect::<String>()
            .chars()
            .rev()
            .collect();

        let heal_id = new_id("heal");
        let mut record = self
            .db
            .save_ci_heal(&CiHealRecord {
                id: heal_id.clone(),
                repo_id: repo.as_ref().map(|r| r.id.clone()),
                gitlab_project_id,
                project_path: project_path.clone(),
                pipeline_id,
                job_id: Some(actual_job_id),
                job_name: job_name.clone(),
                git_ref: git_ref.clone(),
                commit_sha: commit_sha.clone(),
                mr_iid,
                status: "running".to_string(),
                triage: json!({"active_job":crate::activity::job_id()}),
                root_cause: String::new(),
                failure_excerpt: failure_excerpt
                    .chars()
                    .rev()
                    .take(2500)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect(),
                similar_failures: json!([]),
                fix_branch: None,
                fix_mr_iid: None,
                fix_mr_url: None,
                patch_diff: String::new(),
                test_output: String::new(),
                verified: false,
                model_used: self.a100.coding_model().to_string(),
                duration_ms: 0,
                created_at: String::new(),
                updated_at: String::new(),
            })
            .await?;

        let result:Result<CiHealRecord>=async {
        // 1. Search Qdrant `byrag_cicd_failures` + Jina Rerank for similar historical fixes
        let col_fail = self.memory.col_failures();
        let similar = self
            .memory
            .search_and_rerank(
                &format!("{job_name}\n{}", failure_excerpt.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>()),
                &col_fail,
                Some(gitlab_project_id),
                8,
                3,
                true,
            )
            .await;

        // 2. Triage with the decision service
        let triage = self
            .decision_gate
            .triage_ci_failure(&project_path, &job_name, &git_ref, &failure_excerpt, &similar)
            .await;
        record.triage = triage.clone();
        record.triage["active_job"]=json!(crate::activity::job_id());
        record.similar_failures = Value::Array(similar.clone());
        record = self.db.save_ci_heal(&record).await?;

        // Branch A: Transient infra flake -> auto-retry GitLab job
        record.triage["output_language"]=json!(crate::language::current());
        let automatic=matches!(actor,"gitlab-webhook"|"github-webhook");
        if triage["recommended_action"]=="retry_job" && (!automatic || policy.auto_retry_flake) {
            let retried=self.gitlab.retry_job(gitlab_project_id,actual_job_id).await?;
            anyhow::ensure!(retried["id"].as_i64().is_some(),"Provider did not confirm retry");
            record.triage["retried_job_id"]=retried["id"].clone();
            record.status = "retried_flake".to_string();
            record.root_cause = crate::localized!("判定为临时基础设施故障（{:.0}%），已重试 CI 任务 #{actual_job_id}。","Classified as transient infra_flake ({:.0}%). Retried CI job #{actual_job_id}.",
                triage["should_auto_retry"].as_f64().unwrap_or(0.0) * 100.0
            );
            record.duration_ms = started.elapsed().as_millis() as i64;
            record = self.db.save_ci_heal(&record).await?;
            self.db.add_audit(actor, "ci.flake_retried", &format!("{project_path}#job-{actual_job_id}"), json!({"heal_id": heal_id})).await;
            return Ok(record);
        }

        // Branch B: Env misconfig -> flag manual
        if triage["recommended_action"]!="auto_heal" || (automatic && !policy.auto_heal_regression) {
            record.status = "needs_manual".to_string();
            record.root_cause = crate::localized!("当前策略要求人工处理此类故障（{}）。","{} requires manual triage under the current policy.",
                triage["category"].as_str().unwrap_or("env_misconfig")
            );
            record.duration_ms = started.elapsed().as_millis() as i64;
            return self.db.save_ci_heal(&record).await;
        }

        // Branch C: Clone into isolated sandbox, heal with the coding model, verify tests!
        let clone_url = self.gitlab.clone_url(gitlab_project_id,&project_path).await?;
        let sandbox = self.sandbox.clone();
        let heal_id_c = heal_id.clone();
        let ref_c = commit_sha.clone();
        let workspace = tokio::task::spawn_blocking(move || sandbox.clone_repo(&heal_id_c, &clone_url, &ref_c))
            .await??;

        let files = self.sandbox.list_files(&workspace);
        let test_cmd = self.sandbox.detect_test_command(&files);
        let prior_text = if similar.is_empty() {
            "None".to_string()
        } else {
            similar
                .iter()
                .take(3)
                .map(|s| {
                    format!(
                        "Past fix: {}\nRoot cause: {}\n{}",
                        s["title"].as_str().unwrap_or(""),
                        s["root_cause"].as_str().unwrap_or(""),
                        s["text"].as_str().unwrap_or("").chars().take(900).collect::<String>()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };

        let task_prompt = format!(
            "Repository: {project_path} (branch: {git_ref})\nFailing CI Job: {job_name} (#{actual_job_id})\n             Repository files: {}\nTest command: {}\n\n             === CI Failure Log ===\n{failure_excerpt}\n\n             === Similar Past Fixes from Qdrant Memory ===\n{prior_text}\n\n             Inspect the relevant code with read_file, apply surgical edits with edit_file, run run_tests until exit_code=0, verify with git_diff, then call finish(summary, commit_message).",
            files.iter().take(40).cloned().collect::<Vec<_>>().join(", "),
            test_cmd.join(" "),
        );

        let agent = CodingAgent::new(self.a100.clone(), self.sandbox.clone(),self.memory.clone(),gitlab_project_id);
        let outcome = match agent
            .run(&workspace, HEAL_AGENT_ROLE, &task_prompt, &test_cmd, 24)
            .await
        {
            Ok(o) => o,
            Err(e) => {
                record.status = "no_fix_found".to_string();
                record.root_cause = crate::localized!("Coding Agent 未能通过沙箱单测验证: {e}","The fix failed sandbox verification. {e}");
                record.patch_diff = self.sandbox.git_diff_all(&workspace).chars().take(8000).collect();
                record.verified = false;
                record.duration_ms = started.elapsed().as_millis() as i64;
                return self.db.save_ci_heal(&record).await;
            }
        };

        record.model_used=outcome.model.clone();
        let root_cause = outcome.summary.clone();
        let commit_message = if outcome.commit_message.is_empty() {
            crate::localized!("fix(ci): 修复失败的任务 {job_name}","fix(ci): auto-heal failing job {job_name}")
        } else {
            outcome.commit_message.clone()
        };
        let applied_files = outcome.changed_files.clone();
        let last_test_output = outcome.test_output.clone();
        let patch_diff = outcome.patch_diff.clone();
        record.triage["agent"] = json!({
            "api": outcome.api,
            "test_command":outcome.test_command,
            "reasoning_effort": outcome.effort,
            "model": outcome.model,
            "turns": outcome.turns,
            "cached_tokens": outcome.total_cached_tokens,
            "output_tokens": outcome.total_output_tokens,
            "trace": outcome.trace,
        });

        if self.sandbox.diff_contains_secret(&patch_diff) {
            return Err(anyhow!("Generated fix diff contained secret-like pattern; refused to push"));
        }

        // 3. Push fix branch & open REAL Fix MR on GitLab
        let short_id = &heal_id[heal_id.len().saturating_sub(6)..];
        let fix_branch = format!("fix/ci-{pipeline_id}-{actual_job_id}-{short_id}");
        self.gitlab.require_head(gitlab_project_id,&git_ref,&commit_sha).await?;
        let mut actions = Vec::new();
        for rel in &applied_files {
            let full = workspace.join(rel);
            { let content=std::fs::read_to_string(&full)?;
                actions.push(json!({
                    "action": if files.contains(rel) { "update" } else { "create" },
                    "file_path": rel,
                    "content": content
                }));
            }
        }
        if let Err(e) = self
            .gitlab
            .commit_files(gitlab_project_id, &fix_branch, &commit_sha, &commit_message, actions)
            .await
        {
            record.status = "failed".to_string();
            record.root_cause = crate::localized!("沙箱修复已通过，但推送分支 {fix_branch} 失败: {e}","Sandbox tests passed. Could not push branch {fix_branch}. {e}");
            record.patch_diff = patch_diff.chars().take(12000).collect();
            record.test_output = last_test_output.chars().rev().take(4000).collect::<String>().chars().rev().collect();
            record.duration_ms = started.elapsed().as_millis() as i64;
            let _ = self.db.save_ci_heal(&record).await;
            return Err(e);
        }

        let mr_desc = crate::localized!(
            "## CI 自动修复（`{heal_id}`）\n\n- **失败流水线** #{pipeline_id}（任务 `{job_name}` #{actual_job_id}）\n- **故障分类** `{}`（置信度 {:.0}%）\n- **根因** {root_cause}\n- **沙箱测试已通过** `{}`\n\n### 测试日志\n```\n{}\n```",
            "## Autonomous CI Self-Heal (`{heal_id}`)\n\n\
             - **Failed Pipeline:** #{pipeline_id} (Job `{job_name}` #{actual_job_id})\n\
             - **Triage (Decision gate):** `{}` (confidence `{:.0}%`)\n\
             - **Root Cause:** {root_cause}\n\
             - **Sandbox Verification:** PASSED (`{}`)\n\n\
             ### Sandbox Test Output\n```\n{}\n```",
            triage["category"].as_str().unwrap_or("code_regression"),
            triage["category_confidence"].as_f64().unwrap_or(0.0) * 100.0,
            outcome.test_command,
            last_test_output.chars().rev().take(1500).collect::<String>().chars().rev().collect::<String>()
        );
        let files_label=applied_files.iter().map(|p|format!("`{p}`")).collect::<Vec<_>>().join(", ");
        let mr_desc=mr_desc+&crate::localized!(
            "\n\n- 基线 `{commit_sha}`\n- 改动文件 {files_label}\n- 请等待原失败任务在新提交上的 CI 结果。",
            "\n\n- Base `{commit_sha}`\n- Changed files {files_label}\n- Check the previously failed CI job on this new commit."
        );
        let fix_mr = match self
            .gitlab
            .create_merge_request(
                gitlab_project_id,
                &fix_branch,
                &git_ref,
                &format!("fix(ci): {}", root_cause.chars().take(90).collect::<String>()),
                &mr_desc,
            )
            .await
        {
            Ok(m) => m,
            Err(e) => {
                record.status = "failed".to_string();
                record.root_cause = crate::localized!("分支 {fix_branch} 已推送，但创建 Fix MR 失败: {e}","Pushed branch {fix_branch}. Could not create the fix MR. {e}");
                record.fix_branch = Some(fix_branch);
                record.patch_diff = patch_diff.chars().take(12000).collect();
                record.duration_ms = started.elapsed().as_millis() as i64;
                let _ = self.db.save_ci_heal(&record).await;
                return Err(e);
            }
        };

        let fix_mr_iid = fix_mr["iid"].as_i64().ok_or_else(||anyhow!("Provider did not confirm the fix MR"))?;
        let fix_mr_url = fix_mr["web_url"].as_str().map(|s| s.to_string());

        if let Some(orig_mr) = mr_iid {
            let _ = self
                .gitlab
                .comment_merge_request(
                    gitlab_project_id,
                    orig_mr,
                    &crate::localized!(
                        "### Shipwright 已验证 CI 修复\n任务 `{job_name}`（#{actual_job_id}）失败。修复后已通过沙箱测试。\n- **根因** {root_cause}\n- **修复 MR** !{} ({})",
                        "### Shipwright CI Self-Healer\n\
                         CI job `{job_name}` (#{actual_job_id}) failed. Diagnosed by **Shipwright** and verified green in sandbox:\n\
                         - **Root cause:** {root_cause}\n\
                         - **Verified Fix MR:** !{} ({})",
                        fix_mr_iid,
                        fix_mr_url.as_deref().unwrap_or("")
                    ),
                )
                .await;
        }
        let _ = self.gitlab
            .set_commit_status(
                gitlab_project_id,
                &commit_sha,
                "success",
                "shipwright/ci-healer",
                &crate::localized!("已在 {fix_branch} 创建验证通过的修复 MR !{}","Verified Fix MR !{} opened on {fix_branch}", fix_mr_iid),
                fix_mr_url.as_deref(),
            )
            .await;

        // 4. Feedback Flywheel: persist verified fix into Qdrant + Neo4j 5!
        let _ = self
            .memory
            .record_ci_fix(
                gitlab_project_id,
                &project_path,
                &crate::localized!("CI 修复 {job_name} · {}","CI Fix for {job_name}: {}", root_cause.chars().take(100).collect::<String>()),
                &failure_excerpt.chars().rev().take(1500).collect::<String>().chars().rev().collect::<String>(),
                &root_cause,
                &patch_diff.chars().take(3000).collect::<String>(),
                &applied_files,
            )
            .await;

        record.status = "fix_mr_opened".to_string();
        record.root_cause = root_cause;
        record.fix_branch = Some(fix_branch);
        record.fix_mr_iid = Some(fix_mr_iid);
        record.fix_mr_url = fix_mr_url;
        record.patch_diff = patch_diff.chars().take(12000).collect();
        record.test_output = last_test_output.chars().rev().take(4000).collect::<String>().chars().rev().collect();
        record.verified = true;
        record.duration_ms = started.elapsed().as_millis() as i64;
        record = self.db.save_ci_heal(&record).await?;

        self.db.add_audit(
            actor,
            "ci.fix_mr_opened",
            &format!("{project_path}!{}", fix_mr_iid),
            json!({"heal_id": heal_id, "pipeline_id": pipeline_id, "job_id": actual_job_id, "duration_ms": record.duration_ms}),
        ).await;
        Ok(record)
        }.await;
        if let Err(e) = &result {
            sqlx::query("UPDATE ci_heals SET status='failed',root_cause=$2,duration_ms=$3,updated_at=$4 WHERE id=$1 AND status='running'")
                .bind(&heal_id).bind(e.to_string()).bind(started.elapsed().as_millis() as i64).bind(crate::models::now_iso())
                .execute(&self.db.pool).await?;
            self.db
                .add_audit(
                    actor,
                    "ci.heal_failed",
                    &heal_id,
                    json!({"job_id":actual_job_id}),
                )
                .await;
        }
        result
    }
}

#[allow(dead_code)]
fn collect_repo_context(workspace: &Path, files: &[String]) -> String {
    let mut parts = Vec::new();
    let mut total = 0usize;
    for rel in files.iter().take(40) {
        let p = workspace.join(rel);
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(
            ext.as_str(),
            "py" | "rs" | "ts" | "tsx" | "js" | "json" | "toml" | "yaml" | "yml" | "txt" | "md"
        ) {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&p) {
            let block = format!(
                "=== FILE: {rel} ===\n{}\n",
                content.chars().take(4000).collect::<String>()
            );
            if total + block.len() > 28000 {
                break;
            }
            total += block.len();
            parts.push(block);
        }
    }
    parts.join("\n")
}
