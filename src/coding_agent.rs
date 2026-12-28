use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use crate::a100::A100Gateway;
use crate::memory::MemoryService;
use crate::sandbox::SandboxManager;

pub struct CodingAgent {
    a100: Arc<A100Gateway>,
    sandbox: Arc<SandboxManager>,
    memory: Arc<MemoryService>,
    pid: i64,
}

#[derive(Debug, Clone)]
pub struct AgentOutcome {
    pub model: String,
    pub summary: String,
    pub commit_message: String,
    pub changed_files: Vec<String>,
    pub patch_diff: String,
    pub test_command: String,
    pub test_output: String,
    pub verified: bool,
    pub turns: usize,
    pub total_cached_tokens: i64,
    pub total_output_tokens: i64,
    pub trace: Vec<Value>,
    pub api: String,
    pub effort: String,
}

impl CodingAgent {
    pub fn new(
        a100: Arc<A100Gateway>,
        sandbox: Arc<SandboxManager>,
        memory: Arc<MemoryService>,
        pid: i64,
    ) -> Self {
        Self {
            a100,
            sandbox,
            memory,
            pid,
        }
    }

    fn tool_definitions() -> Value {
        json!([
            {
                "type": "function",
                "name": "list_files",
                "description": "Page through repository paths. Use glob to restrict the search.",
                "parameters": {"type":"object","properties":{"offset":{"type":"integer"}}}
            },
            {
                "type":"function","name":"glob",
                "description":"Find repository paths by Git glob, e.g. src/**/*.rs, **/test_*.py. Use the returned offset for the next page.",
                "parameters":{"type":"object","properties":{"pattern":{"type":"string"},"offset":{"type":"integer"}},"required":["pattern"]}
            },
            {
                "type":"function","name":"find_symbol",
                "description":"Find likely declarations of a function, method or type. Returns path:line-end hints. Verify with read_file.",
                "parameters":{"type":"object","properties":{"name":{"type":"string"},"glob":{"type":"string"}},"required":["name"]}
            },
            {
                "type":"function","name":"search_code",
                "description":"Hybrid search of the current checkout by behavior or identifier. Combines lexical matches with semantic candidates and reranks snippets. Use read_file to confirm.",
                "parameters":{"type":"object","properties":{"query":{"type":"string"},"glob":{"type":"string"}},"required":["query"]}
            },
            {
                "type": "function",
                "name": "read_file",
                "description": "Read a file with 1-based line numbers. Read relevant slices before editing.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Relative path inside repository"},
                        "start_line": {"type": "integer", "description": "Optional 1-based start line"},
                        "end_line": {"type": "integer", "description": "Optional 1-based inclusive end line"}
                    },
                    "required": ["path"]
                }
            },
            {
                "type": "function",
                "name": "grep_search",
                "description": "Search for a regex or text pattern across repository files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Regex or literal to search for"},
                        "glob":{"type":"string"},"literal":{"type":"boolean"},
                        "case_sensitive":{"type":"boolean"},"context":{"type":"integer","description":"0-3 surrounding lines"}
                    },
                    "required": ["query"]
                }
            },
            {
                "type": "function",
                "name":"apply_patch",
                "description":"Apply a unified Git diff atomically across one or more text files. Use --- a/path, +++ b/path, @@ hunks with context. Read existing files first. Additions and edits only.",
                "parameters":{"type":"object","properties":{"patch":{"type":"string"}},"required":["patch"]}
            },
            {
                "type": "function",
                "name": "edit_file",
                "description": "Surgical search-and-replace edit on an existing file. Much faster and safer than rewriting the whole file. old_str must match uniquely.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Relative file path"},
                        "old_str": {"type": "string", "description": "Exact existing lines to replace (include 2-3 surrounding lines if needed for uniqueness)"},
                        "new_str": {"type": "string", "description": "Replacement lines"}
                    },
                    "required": ["path", "old_str", "new_str"]
                }
            },
            {
                "type": "function",
                "name": "write_file",
                "description": "Create a new file or replace a small file. Prefer edit_file for existing files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Relative file path"},
                        "content": {"type": "string", "description": "Full file content"}
                    },
                    "required": ["path", "content"]
                }
            },
            {
                "type": "function",
                "name": "run_tests",
                "description": "Run the repository unit test suite in the sandbox and return exit code plus stdout/stderr.",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "required": []
                }
            },
            {
                "type": "function",
                "name": "git_diff",
                "description": "Inspect the current git diff after run_tests. Fetch every page using the returned offset.",
                "parameters": {"type":"object","properties":{"offset":{"type":"integer"}}}
            },
            {
                "type": "function",
                "name":"needs_review",
                "description":"Stop without publishing when the requested change is unsafe, ambiguous or cannot be justified. Give specific evidence and next steps.",
                "parameters":{"type":"object","properties":{"reason":{"type":"string"}},"required":["reason"]}
            },
            {
                "type": "function",
                "name": "finish",
                "description": "Call alone after reading the complete diff of the passing changes. Include behavior and scope in the summary.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "summary": {"type": "string", "description": crate::language::t("用简体中文简述实际改动", "Concise summary of the changes in English")},
                        "commit_message": {"type": "string", "description": crate::language::t("保留如 fix(review): 的前缀，提交说明用简体中文", "Conventional commit with an English description, e.g. fix(review): ...")}
                    },
                    "required": ["summary", "commit_message"]
                }
            }
        ])
    }

    pub async fn run(
        &self,
        workspace: &Path,
        role_instructions: &str,
        task_prompt: &str,
        test_cmd: &[String],
        max_turns: usize,
    ) -> Result<AgentOutcome> {
        let workflow = crate::language::t(
            "定位问题，核对当前提交中的代码及测试，先用 read_file 读取已有文件。只修复与任务直接相关且能够确认的问题，用 edit_file 或 apply_patch 精准修改，补充回归测试。不要放宽或跳过已有断言，不得写入密钥。最后一次修改后运行 run_tests，成功后逐页查看 git_diff，再单独调用 finish。无法确认时用 needs_review 说明原因，不要勉强改动。",
            "Locate the issue in this checkout. Use read_file on existing files before edits. Make a focused fix with edit_file or apply_patch and add appropriate regression tests. Never weaken tests, insert secrets or change unrelated behavior. Run run_tests after final edits. After success inspect all git_diff pages, then call finish alone. Use needs_review when a change cannot be justified.",
        );
        let instructions = format!(
            "{role_instructions}\n\n{workflow}\n\n{}",
            crate::language::instruction()
        );
        let tools = Self::tool_definitions();
        let mut session = crate::protocol::Conversation::default();
        let mut next_input = Value::String(task_prompt.to_string());

        let mut trace: Vec<Value> = Vec::new();
        let mut total_cached_tokens = 0i64;
        let mut total_output_tokens = 0i64;
        let mut read = HashSet::new();
        let mut tested_patch: Option<String> = None;
        let mut diff_seen = false;
        let mut diff_offset = 0usize;
        let mut test_command = String::new();
        let mut last_test_output = String::new();
        let mut final_summary = String::new();
        let mut final_commit = String::new();
        let mut finished = false;
        let mut turns_used = 0usize;

        for turn in 1..=max_turns {
            turns_used = turn;
            let resp = self
                .a100
                .coding_turn(&mut session, &instructions, next_input, &tools)
                .await?;
            let cached = resp["usage"]["input_tokens_details"]["cached_tokens"]
                .as_i64()
                .or_else(|| resp["usage"]["prompt_tokens_details"]["cached_tokens"].as_i64())
                .unwrap_or(0);
            let out_tok = resp["usage"]["output_tokens"]
                .as_i64()
                .or_else(|| resp["usage"]["completion_tokens"].as_i64())
                .unwrap_or(0);
            total_cached_tokens += cached;
            total_output_tokens += out_tok;

            let calls = A100Gateway::extract_function_calls(&resp);
            tracing::info!("CodingAgent turn {turn}/{max_turns}: {} tool call(s), cached_tokens={cached}, out_tokens={out_tok}", calls.len());
            if calls.is_empty() {
                next_input = Value::String(
                    "A text response cannot authorize a commit. Inspect the code, run_tests, review git_diff and call finish alone, or use needs_review with the reason to stop.".into()
                );
                continue;
            }
            let alone = calls.len() == 1;
            let mut tool_outputs = Vec::new();
            for call in calls {
                let t0 = Instant::now();
                let args: Value =
                    serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                crate::activity::event("tool", &format!("T{turn} · {}", call.name)).await;
                let (ok, output, args_hint) = match call.name.as_str() {
                    "list_files" | "glob" | "find_symbol" | "grep_search" | "search_code" => {
                        let q = args["query"].as_str().unwrap_or("");
                        let pattern = args["glob"]
                            .as_str()
                            .or_else(|| args["pattern"].as_str())
                            .unwrap_or("");
                        let name = args["name"].as_str().unwrap_or("");
                        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
                        let hint = [name, q, pattern]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        let output = match call.name.as_str() {
                            "find_symbol" => self.sandbox.find_symbol(workspace, name, pattern),
                            "grep_search"
                                if pattern.is_empty()
                                    && args["case_sensitive"] != true
                                    && args["literal"] != true
                                    && args["context"].is_null() =>
                            {
                                self.sandbox.grep_search(workspace, q)
                            }
                            "grep_search" => self.sandbox.grep(
                                workspace,
                                q,
                                pattern,
                                args["literal"] == true,
                                args["case_sensitive"] == true,
                                args["context"].as_u64().unwrap_or(0) as usize,
                            ),
                            "search_code" => {
                                self.memory
                                    .workspace_search(
                                        self.pid,
                                        workspace,
                                        self.sandbox.clone(),
                                        q,
                                        pattern,
                                    )
                                    .await
                            }
                            _ => self.sandbox.file_page(workspace, pattern, offset),
                        };
                        match output {
                            Ok(out) => (true, truncate_head(&out, 6500), hint),
                            Err(err) => (false, format!("Error: {err}"), hint),
                        }
                    }
                    "read_file" => {
                        let path = args["path"].as_str().unwrap_or("");
                        let s = args["start_line"].as_u64().map(|v| v as usize);
                        let e = args["end_line"].as_u64().map(|v| v as usize);
                        match self.sandbox.read_file(workspace, path, s, e) {
                            Ok(txt) => {
                                read.insert(path.trim_start_matches("./").to_string());
                                (true, truncate_head(&txt, 6000), path.to_string())
                            }
                            Err(err) => (false, format!("Error: {err}"), path.to_string()),
                        }
                    }
                    "apply_patch" | "edit_file" | "write_file" => {
                        let path = args["path"].as_str().unwrap_or("").trim_start_matches("./");
                        let result: Result<(String, String)> = (|| {
                            if call.name == "apply_patch" {
                                let changed = self.sandbox.apply_patch(
                                    workspace,
                                    args["patch"].as_str().unwrap_or(""),
                                    &read,
                                )?;
                                return Ok(("Patch applied".to_string(), changed.join(", ")));
                            }
                            if workspace.join(path).exists() && !read.contains(path) {
                                return Err(anyhow!("Use read_file on {path} before editing"));
                            }
                            let message = if call.name == "edit_file" {
                                let replacement = args["new_str"]
                                    .as_str()
                                    .ok_or_else(|| anyhow!("new_str is required"))?;
                                self.sandbox.edit_file(
                                    workspace,
                                    path,
                                    args["old_str"].as_str().unwrap_or(""),
                                    replacement,
                                )?
                            } else {
                                let contents = args["content"]
                                    .as_str()
                                    .ok_or_else(|| anyhow!("content is required"))?;
                                self.sandbox.write_file(workspace, path, contents)?;
                                format!("Wrote {path} ({} lines)", contents.lines().count())
                            };
                            Ok((message, path.to_string()))
                        })();
                        match result {
                            Ok((message, paths)) => {
                                tested_patch = None;
                                diff_seen = false;
                                diff_offset = 0;
                                (true, message, paths)
                            }
                            Err(e) => (false, format!("Error: {e}"), path.to_string()),
                        }
                    }
                    "run_tests" => {
                        let before = self.sandbox.git_diff_all(workspace);
                        let (actual, code, out) =
                            self.sandbox.run_suite(workspace, test_cmd).await?;
                        test_command = actual;
                        last_test_output = format!("$ {test_command}\n{out}");
                        diff_seen = false;
                        diff_offset = 0;
                        let same = before == self.sandbox.git_diff_all(workspace);
                        tested_patch =
                            (code == 0 && same && !before.trim().is_empty()).then_some(before);
                        let next = if !same {
                            "Workspace changed during tests. Inspect and rerun."
                        } else if tested_patch.is_some() {
                            "Next inspect git_diff."
                        } else {
                            ""
                        };
                        (
                            code == 0 && same,
                            format!(
                                "exit_code={code} {next}\n{}",
                                truncate_tail(&last_test_output, 4500)
                            ),
                            test_command.clone(),
                        )
                    }
                    "git_diff" => {
                        let diff = self.sandbox.git_diff_all(workspace);
                        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
                        if offset != 0 && offset != diff_offset {
                            (
                                false,
                                format!("Read the next page at offset={diff_offset}"),
                                String::new(),
                            )
                        } else {
                            let mut page = diff.chars().skip(offset).take(8000).collect::<String>();
                            diff_offset = offset + page.chars().count();
                            let more = diff_offset < diff.chars().count();
                            diff_seen = !more && tested_patch.as_ref() == Some(&diff);
                            if more {
                                page.push_str(&format!(
                                    "\nMore changes: git_diff offset={diff_offset}"
                                ))
                            }
                            if page.is_empty() {
                                page.push_str("No changes")
                            }
                            (true, page, format!("offset={offset}"))
                        }
                    }
                    "needs_review" => {
                        let reason = args["reason"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(800)
                            .collect::<String>();
                        anyhow::bail!(
                            "{}",
                            crate::localized!(
                                "需要人工核对，未提交改动。{reason}",
                                "Manual review required. No changes published. {reason}"
                            )
                        )
                    }
                    "finish" => {
                        let summary = args["summary"].as_str().unwrap_or("").trim();
                        let commit = args["commit_message"].as_str().unwrap_or("").trim();
                        if !alone || summary.is_empty() || commit.is_empty() {
                            (
                                false,
                                "Call finish alone with summary and commit_message.".into(),
                                String::new(),
                            )
                        } else if tested_patch.is_none() {
                            (
                                false,
                                "Run tests on the final non-empty changes first.".into(),
                                String::new(),
                            )
                        } else if !diff_seen {
                            (
                                false,
                                "Read the complete git_diff after the last passing test.".into(),
                                String::new(),
                            )
                        } else {
                            final_summary = summary.chars().take(1500).collect();
                            final_commit = commit
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .take(120)
                                .collect();
                            finished = true;
                            (true, "Final changes verified.".to_owned(), String::new())
                        }
                    }
                    other => (false, format!("Unknown tool: {other}"), String::new()),
                };

                crate::activity::event(
                    if ok { "ok" } else { "error" },
                    &format!("T{turn} · {} · {} ms", call.name, t0.elapsed().as_millis()),
                )
                .await;
                trace.push(json!({
                    "turn": turn,
                    "tool": call.name,
                    "args": args_hint,
                    "ok": ok,
                    "ms": t0.elapsed().as_millis() as i64
                }));
                tool_outputs.push(json!({
                    "type": "function_call_output",
                    "call_id": call.call_id,
                    "output": output
                }));
            }

            if finished {
                break;
            }
            next_input = Value::Array(tool_outputs);
        }

        let changed_files = self.sandbox.changed_files(workspace)?;
        let patch_diff = self.sandbox.git_diff_all(workspace);
        let verified = finished
            && diff_seen
            && !changed_files.is_empty()
            && tested_patch.as_ref() == Some(&patch_diff);
        if !verified {
            return Err(anyhow!(crate::localized!(
                "经过 {turns_used} 轮仍未完成最终测试、差异复核和结束确认，未提交改动。",
                "Verification, diff inspection and final confirmation did not complete in {turns_used} turns. No changes published."
            )));
        }

        let protocol = session.protocol().ok_or_else(|| anyhow!("no model turn"))?;
        Ok(AgentOutcome {
            model: session
                .standby
                .as_ref()
                .map(|t| t.choice.model.clone())
                .unwrap_or_else(|| self.a100.coding_model().to_string()),
            api: format!("/v1{}", protocol.path()),
            effort: if protocol == crate::protocol::Protocol::Responses {
                session
                    .standby
                    .as_ref()
                    .map(|t| t.choice.effort.clone())
                    .unwrap_or_else(|| self.a100.coding_effort().to_owned())
            } else {
                String::new()
            },
            summary: final_summary,
            test_command,
            commit_message: final_commit,
            changed_files,
            patch_diff,
            test_output: last_test_output,
            verified,
            turns: turns_used,
            total_cached_tokens,
            total_output_tokens,
            trace,
        })
    }
}

fn truncate_head(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        format!(
            "{}\n... (truncated)",
            s.chars().take(max_chars).collect::<String>()
        )
    }
}

fn truncate_tail(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let tail: String = s
            .chars()
            .rev()
            .take(max_chars)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("... (truncated)\n{tail}")
    }
}
