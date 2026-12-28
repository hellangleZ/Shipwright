use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use crate::a100::A100Gateway;
use crate::coding_agent::CodingAgent;
use crate::db::Database;
use crate::gitlab::GitLabClient;
use crate::memory::MemoryService;
use crate::models::new_id;
use crate::sandbox::SandboxManager;

const ISSUE_AGENT_ROLE: &str = r#"Prepare a small reviewable MR for the supplied issue. Validate each requested behavior against the checked-out code. State what changed, why and what still needs CI or human verification.
Follow the repository's existing conventions, inspect files with read_file/grep_search, make surgical edits via edit_file (or write_file for new files/tests), run run_tests until all tests pass, check git_diff, and call finish. Never add secrets."#;

pub struct IssueCoderService {
    db: Arc<Database>,
    a100: Arc<A100Gateway>,
    gitlab: Arc<GitLabClient>,
    memory: Arc<MemoryService>,
    sandbox: Arc<SandboxManager>,
}

impl IssueCoderService {
    pub fn new(
        db: Arc<Database>,
        a100: Arc<A100Gateway>,
        gitlab: Arc<GitLabClient>,
        memory: Arc<MemoryService>,
        sandbox: Arc<SandboxManager>,
    ) -> Self {
        Self {
            db,
            a100,
            gitlab,
            memory,
            sandbox,
        }
    }

    pub async fn implement_issue_to_mr(
        &self,
        gitlab_project_id: i64,
        title: &str,
        description: &str,
        issue_iid: Option<i64>,
        base_branch: Option<&str>,
        actor: &str,
    ) -> Result<Value> {
        let started = Instant::now();
        let proj = self.gitlab.get_project(gitlab_project_id).await?;
        let project_path = proj["path_with_namespace"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let target_branch = base_branch
            .unwrap_or_else(|| proj["default_branch"].as_str().unwrap_or("main"))
            .to_string();

        let col_code = self.memory.col_code();
        let relevant = self
            .memory
            .search_and_rerank(
                &format!("{title}\n{description}"),
                &col_code,
                Some(gitlab_project_id),
                12,
                5,
                true,
            )
            .await;
        let rel_text = if relevant.is_empty() {
            "None".to_string()
        } else {
            relevant
                .iter()
                .filter_map(|r| {
                    r["text"]
                        .as_str()
                        .map(|s| s.chars().take(1000).collect::<String>())
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        };

        let task_id = new_id("iss");
        let clone_url = self
            .gitlab
            .clone_url(gitlab_project_id, &project_path)
            .await?;
        let sbx = self.sandbox.clone();
        let tid = task_id.clone();
        let sha = self
            .gitlab
            .get_commit(gitlab_project_id, &target_branch)
            .await?["id"]
            .as_str()
            .ok_or_else(|| anyhow!("missing target SHA"))?
            .to_string();
        let tb = sha.clone();
        let workspace =
            tokio::task::spawn_blocking(move || sbx.clone_repo(&tid, &clone_url, &tb)).await??;
        let files = self.sandbox.list_files(&workspace);
        let test_cmd = self.sandbox.detect_test_command(&files);

        let task_prompt = format!(
            "Repository: {project_path} (base branch: {target_branch})\nIssue: {title}\nDescription:\n{description}\n\
             Repository files: {}\nTest command: {}\n\n\
             === Related code ===\n{rel_text}\n\n\
             Use read_file to inspect existing code and tests, apply minimal surgical edits via edit_file (or create tests via write_file), run run_tests until passing, inspect git_diff, and call finish.",
            files.iter().take(40).cloned().collect::<Vec<_>>().join(", "),
            test_cmd.join(" "),
        );

        let agent = CodingAgent::new(
            self.a100.clone(),
            self.sandbox.clone(),
            self.memory.clone(),
            gitlab_project_id,
        );
        let outcome = agent
            .run(&workspace, ISSUE_AGENT_ROLE, &task_prompt, &test_cmd, 24)
            .await?;

        if self.sandbox.diff_contains_secret(&outcome.patch_diff) {
            return Err(anyhow!("Secret-like pattern detected in generated patch"));
        }

        let branch_name = format!(
            "agent/issue-{}",
            issue_iid
                .map(|i| format!("{i}-{}", &task_id[task_id.len() - 6..]))
                .unwrap_or_else(|| task_id[task_id.len().saturating_sub(6)..].to_string())
        );
        self.gitlab
            .require_head(gitlab_project_id, &target_branch, &sha)
            .await?;
        let mut actions = Vec::new();
        for rel in &outcome.changed_files {
            {
                let content = std::fs::read_to_string(workspace.join(rel))?;
                actions.push(json!({
                    "action": if files.contains(rel) { "update" } else { "create" },
                    "file_path": rel,
                    "content": content
                }));
            }
        }
        let change_title = outcome
            .summary
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_else(|| crate::language::t("实现需求", "Implement requested change"))
            .trim()
            .chars()
            .take(100)
            .collect::<String>();
        let commit_msg = if outcome.commit_message.is_empty() {
            format!("feat: {change_title}")
        } else {
            outcome.commit_message.clone()
        };
        self.gitlab
            .commit_files(gitlab_project_id, &branch_name, &sha, &commit_msg, actions)
            .await?;

        let test_status = if outcome.verified { "passed" } else { "failed" };
        let issue = issue_iid
            .map(|id| format!("Refs #{id}\n\n"))
            .unwrap_or_default();
        let body=crate::localized!(
            "## Shipwright 变更说明\n\n{issue}{}\n\n### 验证范围\n\n- 基线 `{target_branch}` · `{sha}`\n- 改动文件 {}\n- 沙箱命令 `{}` 已成功退出\n- 仍需核对远端 CI 结果和需求验收条件。",
            "## Shipwright change summary\n\n{issue}{}\n\n### Verification scope\n\n- Base `{target_branch}` · `{sha}`\n- Changed files {}\n- Sandbox command `{}` exited successfully\n- Check remote CI and confirm the acceptance criteria before merging.",
            outcome.summary, outcome.changed_files.iter().map(|f|format!("`{f}`")).collect::<Vec<_>>().join(", "),outcome.test_command
        );
        let mr = self
            .gitlab
            .create_merge_request(
                gitlab_project_id,
                &branch_name,
                &target_branch,
                &commit_msg.chars().take(100).collect::<String>(),
                &body,
            )
            .await
            .map_err(|e| {
                anyhow!(crate::localized!(
                    "分支 {branch_name} 已提交，请核对代码平台的 MR 列表。{e}",
                    "Branch {branch_name} was pushed. Check the provider for the MR. {e}"
                ))
            })?;
        anyhow::ensure!(
            mr["iid"].as_i64().is_some_and(|i| i > 0),
            "Branch {branch_name} was pushed but no MR number was confirmed"
        );

        let duration_ms = started.elapsed().as_millis() as i64;
        self.db.add_audit(
            actor,
            "issue.mr_created",
            &format!("{project_path}!{}", mr["iid"].as_i64().unwrap_or(0)),
            json!({"branch": branch_name, "test_status": test_status, "turns": outcome.turns, "duration_ms": duration_ms}),
        ).await;
        Ok(json!({
            "project_path": project_path,
            "branch": branch_name,
            "mr_iid": mr["iid"],
            "mr_url": mr["web_url"],
            "changed_files": outcome.changed_files,
            "test_status": test_status,
            "test_command":outcome.test_command,
            "test_output": outcome.test_output.chars().rev().take(2500).collect::<String>().chars().rev().collect::<String>(),
            "summary": outcome.summary,
            "output_language":crate::language::current(),
            "agent_turns": outcome.turns,
            "cached_tokens": outcome.total_cached_tokens,
            "agent_trace": outcome.trace,
            "duration_ms": duration_ms
        }))
    }
}
