use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Result};
use regex::Regex;
use serde_json::{json, Value};

use crate::config::Config;
use crate::db::Database;
use crate::gitlab::GitLabClient;
use crate::k8s::{slugify_k8s, K8sClient};
use crate::models::new_id;

pub struct K8sJobSandboxRunner {
    cfg: Config,
    db: Arc<Database>,
    k8s: Arc<K8sClient>,
    gitlab: Arc<GitLabClient>,
}

impl K8sJobSandboxRunner {
    pub fn new(
        cfg: Config,
        db: Arc<Database>,
        k8s: Arc<K8sClient>,
        gitlab: Arc<GitLabClient>,
    ) -> Self {
        Self {
            cfg,
            db,
            k8s,
            gitlab,
        }
    }

    pub fn detect_ci_image(cfg: &Config, files_map: &HashMap<String, String>) -> String {
        if let Some(ci) = files_map.get(".gitlab-ci.yml") {
            if let Some(cap) = Regex::new(r#"(?m)^image:\s*['"]?([A-Za-z0-9._/\-:@]+)['"]?\s*$"#)
                .unwrap()
                .captures(ci)
            {
                let img = cap[1].trim();
                if !img.is_empty() && !img.contains('$') {
                    return img.to_string();
                }
            }
        }
        if files_map.contains_key("Cargo.toml") {
            "rust:1-slim-bookworm".to_string()
        } else if files_map.contains_key("go.mod") {
            "golang:1.22-alpine".to_string()
        } else if files_map.contains_key("package.json")
            && !files_map.keys().any(|k| k.ends_with(".py"))
        {
            "node:20-alpine".to_string()
        } else {
            cfg.k8s_python_image.clone()
        }
    }

    pub fn detect_shell_test_cmd(files_map: &HashMap<String, String>) -> String {
        if files_map.contains_key("Cargo.toml") {
            if files_map.contains_key("Cargo.lock") {
                "cargo test --locked".to_string()
            } else {
                "cargo test".to_string()
            }
        } else if files_map.contains_key("go.mod") {
            "go test ./...".to_string()
        } else if files_map.contains_key("package.json")
            && !files_map.keys().any(|k| k.ends_with(".py"))
        {
            if files_map.contains_key("package-lock.json") {
                "npm ci && npm test".to_string()
            } else {
                "npm test".to_string()
            }
        } else {
            "python3 -m pytest -q".to_string()
        }
    }

    /// Run a real ephemeral Kubernetes `batch/v1 Job` in `shipwright-sandboxes`
    /// using the target repository's declared `.gitlab-ci.yml` container image!
    pub async fn run_repo_job(
        &self,
        gitlab_project_id: i64,
        git_ref: &str,
        override_image: Option<&str>,
        override_cmd: Option<&str>,
    ) -> Result<Value> {
        if !self.k8s.is_in_cluster() {
            return Err(anyhow!(
                "Kubernetes cluster not reachable from control plane"
            ));
        }
        let started = Instant::now();
        let proj = self.gitlab.get_project(gitlab_project_id).await?;
        let project_path = proj["path_with_namespace"]
            .as_str()
            .unwrap_or("repo")
            .to_string();

        let commit = self.gitlab.get_commit(gitlab_project_id, git_ref).await?;
        let sha = commit["id"]
            .as_str()
            .ok_or_else(|| anyhow!("no resolved commit"))?;
        let tree = self.gitlab.list_tree(gitlab_project_id, sha).await?;
        anyhow::ensure!(
            !tree.is_empty() && tree.len() <= 400,
            "empty or oversized source tree"
        );
        let mut bundle = HashMap::new();
        let mut total = 0;
        for item in tree {
            let path = item["path"]
                .as_str()
                .ok_or_else(|| anyhow!("missing file path"))?;
            anyhow::ensure!(
                item["mode"] != "120000",
                "symlinks require a dedicated build"
            );
            let raw = self
                .gitlab
                .get_raw_file(gitlab_project_id, path, sha)
                .await?;
            total += raw.len();
            anyhow::ensure!(total <= 750000, "source bundle exceeds sandbox limit");
            bundle.insert(path.to_owned(), raw);
        }
        let (image, cmd, k8s_name, exit_code, logs_tail) =
            Self::execute(&self.cfg, &self.k8s, bundle, override_image, override_cmd).await?;
        let status = match exit_code {
            0 => "succeeded",
            124 => "timeout",
            _ => "failed",
        };
        let duration_ms = started.elapsed().as_millis() as i64;
        self.db
            .record_sandbox_job(
                gitlab_project_id,
                &project_path,
                sha,
                &image,
                &cmd,
                &k8s_name,
                status,
                exit_code,
                &logs_tail
                    .chars()
                    .rev()
                    .take(4000)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>(),
                duration_ms,
            )
            .await
    }

    pub async fn verify_fixture(cfg: &Config) -> Result<()> {
        let k8s = K8sClient::new();
        anyhow::ensure!(k8s.is_in_cluster(), "run the fixture in a worker Pod");
        for (expression, expected) in [("False", 1), ("True", 0)] {
            let tests=format!("import unittest\nclass Control(unittest.TestCase):\n    def test_ok(self): pass\ndef test_mixed():\n    assert {expression}\n");
            let files = HashMap::from([
                ("tests/test_mixed.py".to_string(), tests),
                ("Cargo.lock".into(), "fixture".into()),
            ]);
            let (_, _, _, code, out) = Self::execute(cfg, &k8s, files, None, None).await?;
            anyhow::ensure!(
                code == expected
                    && out.contains(if expected == 0 {
                        "2 passed"
                    } else {
                        "1 failed, 1 passed"
                    }),
                "unexpected test result {code}: {out}"
            );
            println!("Kubernetes sandbox verified {code}, mixed Python suite");
        }
        Ok(())
    }

    pub async fn test_checkout(dir: &Path) -> Result<(String, i32, String)> {
        let cfg = Config::from_env();
        let k8s = K8sClient::new();
        let files = std::process::Command::new("git")
            .args([
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ])
            .current_dir(dir)
            .output()?;
        anyhow::ensure!(files.status.success(), "cannot enumerate checkout");
        let mut bundle = HashMap::new();
        let mut size = 0;
        for path in std::str::from_utf8(&files.stdout)?
            .split('\0')
            .filter(|p| !p.is_empty())
        {
            let file = dir.join(path);
            anyhow::ensure!(
                file.symlink_metadata()?.is_file(),
                "unsupported non-file in checkout"
            );
            size += file.metadata()?.len();
            anyhow::ensure!(size <= 750000, "source bundle exceeds sandbox limit");
            bundle.insert(path.to_string(), std::fs::read_to_string(file)?);
        }
        let (_, cmd, _, exit, logs) = Self::execute(&cfg, &k8s, bundle, None, None).await?;
        Ok((cmd, exit, logs))
    }

    async fn execute(
        cfg: &Config,
        k8s: &K8sClient,
        bundle: HashMap<String, String>,
        override_image: Option<&str>,
        override_cmd: Option<&str>,
    ) -> Result<(String, String, String, i32, String)> {
        anyhow::ensure!(
            !bundle.is_empty()
                && bundle.iter().all(|(p, data)| !data.contains('\0')
                    && !data.contains('\u{fffd}')
                    && Path::new(p)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))),
            "incomplete or binary checkout"
        );
        let encoded = serde_json::to_string(&bundle)?;
        anyhow::ensure!(
            encoded.len() <= 800000,
            "encoded bundle exceeds sandbox limit"
        );
        let image = override_image
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| Self::detect_ci_image(cfg, &bundle));
        let cmd = override_cmd
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| Self::detect_shell_test_cmd(&bundle));

        let ns = &cfg.k8s_sandbox_namespace;
        let run_uid = new_id("job");
        let k8s_name = slugify_k8s(&format!("sbx-{run_uid}"), 52);

        let unpack_py = r#"import json, os, pathlib
bundle = json.loads(pathlib.Path('/bundle/files.json').read_text(encoding='utf-8'))
root = pathlib.Path('/tmp/work')
root.mkdir(parents=True, exist_ok=True)
for rel, content in bundle.items():
    if rel.startswith('/') or '..' in pathlib.Path(rel).parts:
        raise ValueError('invalid path')
    dst = root / rel
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_text(content, encoding='utf-8')
print(f'[shipwright-k8s-job] unpacked {len(bundle)} files into /tmp/work', flush=True)
"#;
        let cm_data = json!({
            "files.json": encoded,
            "unpack.py": unpack_py,
        });
        k8s.ensure_namespace(ns).await?;
        k8s.upsert_configmap(ns, &k8s_name, cm_data, &k8s_name)
            .await?;

        let install = if cmd == "python3 -m pytest -q" {
            "python3 -c 'import pytest' 2>/dev/null || python3 -m pip install --disable-pip-version-check pytest==8.4.2"
        } else {
            ":"
        };
        let script = format!("set -e\ncd /tmp/work\nexport PYTHONPATH=/tmp/work\n{install}\n{cmd}");
        let result = k8s
            .run_ephemeral_job(ns, &k8s_name, &image, &script, &k8s_name, 240)
            .await;
        if let Err(e) = k8s.delete_job_and_configmap(ns, &k8s_name).await {
            tracing::warn!(error=%e,"sandbox cleanup failed")
        }
        let (code, log) = result?;
        Ok((image, cmd, k8s_name, code, log))
    }
}
