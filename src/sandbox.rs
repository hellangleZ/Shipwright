use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, Result};
use regex::Regex;
use url::Url;

#[path = "workspace_tools.rs"]
mod tools;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".venv",
    "venv",
    "node_modules",
    ".next",
    "__pycache__",
    ".pytest_cache",
    "dist",
    "build",
    "target",
];

#[derive(Clone)]
pub struct Workspace(std::sync::Arc<tempfile::TempDir>);
impl std::ops::Deref for Workspace {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}
impl AsRef<Path> for Workspace {
    fn as_ref(&self) -> &Path {
        self.0.path()
    }
}

type MergeWorkspace = (Workspace, Vec<String>, Vec<(String, String)>);

pub struct SandboxManager {
    root: PathBuf,
    trusted_http_netloc: String,
    secret_re: Regex,
}

impl SandboxManager {
    pub fn new(root: PathBuf, gitlab_url: &str) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let netloc = Url::parse(gitlab_url)
            .ok()
            .map(|u| {
                format!(
                    "{}{}",
                    u.host_str().unwrap_or(""),
                    u.port().map(|p| format!(":{p}")).unwrap_or_default()
                )
            })
            .unwrap_or_default();
        let secret_re = Regex::new(
            r"(?i)\b(password|passwd|api[_-]?key|secret[_-]?key|private[_-]?key|access[_-]?token)\b\s*[:=]\s*['\x22]?[^'\x22\s#]{10,}",
        )
        .unwrap();
        Self {
            root,
            trusted_http_netloc: netloc,
            secret_re,
        }
    }

    pub fn diff_contains_secret(&self, diff: &str) -> bool {
        diff.lines().any(|line| {
            line.starts_with('+')
                && !line.starts_with("+++")
                && (self.secret_re.is_match(line) || line.contains("BEGIN PRIVATE KEY"))
        })
    }

    fn resolve_safe_path(&self, workspace: &Path, rel_path: &str) -> Result<PathBuf> {
        let cleaned = rel_path.trim().trim_start_matches("./");
        if cleaned.is_empty() {
            return Err(anyhow!("empty path rejected"));
        }
        let rel = Path::new(cleaned);
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(anyhow!("unsafe path rejected: {rel_path}"));
        }
        let target = workspace.join(rel);
        let canon_root = workspace.canonicalize()?;
        if target.exists() {
            let canon_target = target.canonicalize()?;
            if !canon_target.starts_with(&canon_root) {
                return Err(anyhow!("path escapes sandbox: {rel_path}"));
            }
        } else if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
            let canon_parent = parent.canonicalize()?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(anyhow!("path escapes sandbox: {rel_path}"));
            }
        }
        Ok(target)
    }

    fn workspace(&self, id: &str) -> Result<Workspace> {
        std::fs::create_dir_all(&self.root)?;
        Ok(Workspace(std::sync::Arc::new(
            tempfile::Builder::new().prefix(id).tempdir_in(&self.root)?,
        )))
    }
    pub fn head(&self, workspace: &Path) -> Result<String> {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(workspace)
            .output()?;
        anyhow::ensure!(out.status.success(), "missing git HEAD");
        Ok(String::from_utf8(out.stdout)?.trim().to_string())
    }

    pub fn clone_repo(&self, task_id: &str, clone_url: &str, sha: &str) -> Result<Workspace> {
        anyhow::ensure!(
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "expected full commit SHA"
        );
        let parsed = Url::parse(clone_url).map_err(|_| anyhow!("invalid clone url"))?;
        let netloc = format!(
            "{}{}",
            parsed.host_str().unwrap_or(""),
            parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        if parsed.scheme() == "http" && netloc != self.trusted_http_netloc {
            return Err(anyhow!("untrusted http clone origin"));
        }

        let dir = self.workspace(task_id)?;
        for args in [
            vec!["init", "-q"],
            vec!["remote", "add", "origin", clone_url],
            vec!["fetch", "--no-tags", "--depth=1", "origin", sha],
            vec!["checkout", "--detach", sha],
            vec!["config", "user.name", "Shipwright Agent"],
            vec!["config", "user.email", "shipwright@local"],
        ] {
            let out = Command::new("git")
                .args(&args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .current_dir(&dir)
                .output()?;
            anyhow::ensure!(
                out.status.success(),
                "git {} failed for requested commit",
                args[0]
            );
        }
        anyhow::ensure!(self.head(&dir)? == sha, "unexpected checkout SHA");
        Ok(dir)
    }

    pub fn list_files(&self, workspace: &Path) -> Vec<String> {
        if workspace.join(".git").exists() {
            if let Ok(files) = self.glob_files(workspace, "") {
                return files;
            }
        }
        let mut files = Vec::new();
        walk_dir(workspace, workspace, &mut files);
        files.sort();
        files
    }

    pub fn read_file(
        &self,
        workspace: &Path,
        rel_path: &str,
        start_line: Option<usize>,
        end_line: Option<usize>,
    ) -> Result<String> {
        let target = self.resolve_safe_path(workspace, rel_path)?;
        if !target.is_file() {
            return Err(anyhow!("file not found: {rel_path}"));
        }
        let content = std::fs::read_to_string(&target)?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let start = start_line.unwrap_or(1).max(1);
        let default_end = start.saturating_add(249).min(total.max(1));
        let end = end_line.unwrap_or(default_end).min(total);
        if total == 0 {
            return Ok(format!("[{rel_path}: empty file]"));
        }
        if end < start || start > total {
            return Err(anyhow!(
                "invalid line range {start}..={end} for {total} lines"
            ));
        }
        let mut out = format!("[{rel_path} lines {start}..={end} of {total}]\n");
        for (idx, line) in lines.iter().enumerate().take(end).skip(start - 1) {
            out.push_str(&format!("{:>4}: {}\n", idx + 1, line));
        }
        Ok(out)
    }

    pub fn edit_file(
        &self,
        workspace: &Path,
        rel_path: &str,
        old_str: &str,
        new_str: &str,
    ) -> Result<String> {
        if old_str.is_empty() {
            return Err(anyhow!(
                "old_str cannot be empty; use write_file to create a new file"
            ));
        }
        let target = self.resolve_safe_path(workspace, rel_path)?;
        if !target.is_file() {
            return Err(anyhow!(
                "file not found: {rel_path}; use write_file to create it"
            ));
        }
        let content = std::fs::read_to_string(&target)?;
        let matches = content.matches(old_str).count();
        if matches == 0 {
            return Err(anyhow!(
                "old_str not found in {rel_path}. Call read_file to inspect exact lines and indentation."
            ));
        }
        if matches > 1 {
            return Err(anyhow!(
                "old_str matched {matches} occurrences in {rel_path}. Include 2-3 more surrounding lines to make it unique."
            ));
        }
        let updated = content.replacen(old_str, new_str, 1);
        std::fs::write(&target, &updated)?;
        Ok(format!(
            "Successfully edited {rel_path} ({} -> {} lines)",
            content.lines().count(),
            updated.lines().count()
        ))
    }

    pub fn write_file(&self, workspace: &Path, rel_path: &str, content: &str) -> Result<()> {
        let target = self.resolve_safe_path(workspace, rel_path)?;
        std::fs::write(&target, content)?;
        Ok(())
    }

    pub fn grep_search(&self, workspace: &Path, query: &str) -> Result<String> {
        self.grep(workspace, query, "", false, false, 0)
    }

    pub fn detect_test_command(&self, files: &[String]) -> Vec<String> {
        if files.iter().any(|f| f == "Cargo.toml") {
            return vec!["cargo".to_string(), "test".to_string()];
        }
        if files.iter().any(|f| f == "go.mod") {
            return vec!["go".to_string(), "test".to_string(), "./...".to_string()];
        }
        if files.iter().any(|f| f == "package.json") && !files.iter().any(|f| f.ends_with(".py")) {
            return vec![
                "npm".to_string(),
                "test".to_string(),
                "--".to_string(),
                "--watch=false".to_string(),
            ];
        }
        vec!["python3".into(), "-m".into(), "pytest".into(), "-q".into()]
    }

    pub async fn run_suite(
        self: &std::sync::Arc<Self>,
        workspace: &Path,
        cmd: &[String],
    ) -> Result<(String, i32, String)> {
        let (actual, code, log) = if std::env::var_os("KUBERNETES_SERVICE_HOST").is_some() {
            crate::k8s_job_runner::K8sJobSandboxRunner::test_checkout(workspace).await?
        } else {
            let sbx = self.clone();
            let ws = workspace.to_path_buf();
            let argv = cmd.to_vec();
            let (code, log) =
                tokio::task::spawn_blocking(move || sbx.run_test_command(&ws, &argv)).await??;
            (cmd.join(" "), code, log)
        };
        if code == 0 && empty_test_run(&actual, &log) {
            return Ok((actual, 5, format!("{log}\nNo tests executed.")));
        }
        Ok((actual, code, log))
    }

    pub fn run_test_command(&self, workspace: &Path, cmd: &[String]) -> Result<(i32, String)> {
        if cmd.is_empty() {
            return Err(anyhow!("empty test command"));
        }
        let exe = Path::new(&cmd[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if !matches!(
            exe,
            "python" | "python3" | "pytest" | "cargo" | "go" | "npm"
        ) {
            return Err(anyhow!("executable not allowed in sandbox: {exe}"));
        }
        if matches!(exe, "python" | "python3")
            && !(cmd.get(1).map(|s| s.as_str()) == Some("-m")
                && matches!(
                    cmd.get(2).map(|s| s.as_str()),
                    Some("pytest") | Some("unittest")
                ))
        {
            return Err(anyhow!(
                "python sandbox execution restricted to pytest/unittest"
            ));
        }
        if matches!(exe, "cargo" | "go" | "npm") && cmd.get(1).map(|s| s.as_str()) != Some("test") {
            return Err(anyhow!(
                "{exe} sandbox execution restricted to '{exe} test'"
            ));
        }
        let mut proc = Command::new(&cmd[0]);
        let test_home = tempfile::tempdir()?;
        proc.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", test_home.path())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(&cmd[1..])
            .current_dir(workspace)
            .env("PYTHONPATH", workspace);
        let log = tempfile::NamedTempFile::new()?;
        let mut child = proc
            .stdout(log.as_file().try_clone()?)
            .stderr(log.as_file().try_clone()?)
            .spawn()?;
        let now = std::time::Instant::now();
        let code = loop {
            if let Some(status) = child.try_wait()? {
                break status.code().unwrap_or(1);
            }
            if now.elapsed().as_secs() > 180 {
                let _ = child.kill();
                let _ = child.wait();
                return Ok((124, "test timeout".into()));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let combined = String::from_utf8_lossy(&std::fs::read(log.path())?).into_owned();
        if code == 0 && empty_test_run(&cmd.join(" "), &combined) {
            return Ok((5, combined));
        }
        Ok((code, combined))
    }

    pub fn changed_files(&self, workspace: &Path) -> Result<Vec<String>> {
        let out = Command::new("git")
            .args(["status", "--porcelain=v1", "--no-renames", "-z", "-uall"])
            .current_dir(workspace)
            .output()?;
        anyhow::ensure!(out.status.success(), "cannot inspect modified files");
        let mut files = Vec::new();
        for row in std::str::from_utf8(&out.stdout)?
            .split('\0')
            .filter(|r| !r.is_empty())
        {
            let path = row.get(3..).ok_or_else(|| anyhow!("invalid Git status"))?;
            anyhow::ensure!(
                !row[..2].contains('D'),
                "Deleted files require manual review: {path}"
            );
            if !is_test_cache(path) {
                files.push(path.to_string())
            }
        }
        files.sort();
        files.dedup();
        Ok(files)
    }

    pub fn clone_and_try_merge(
        &self,
        task_id: &str,
        clone_url: &str,
        source_branch: &str,
        target_branch: &str,
    ) -> Result<MergeWorkspace> {
        if clone_url.starts_with('-')
            || source_branch.starts_with('-')
            || target_branch.starts_with('-')
        {
            return Err(anyhow!("refusing option-like git arguments"));
        }
        let parsed = Url::parse(clone_url).map_err(|_| anyhow!("invalid clone url"))?;
        let netloc = format!(
            "{}{}",
            parsed.host_str().unwrap_or(""),
            parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        if parsed.scheme() == "http" && netloc != self.trusted_http_netloc {
            return Err(anyhow!("untrusted http clone origin"));
        }
        let dir = self.workspace(task_id)?;

        // Full clone (not --depth 1) so git finds true merge-base between source and target branches
        let out = Command::new("git")
            .args([
                "clone",
                "--no-single-branch",
                "--",
                clone_url,
                dir.to_str().unwrap(),
            ])
            .output()?;
        if !out.status.success() {
            return Err(anyhow!("git clone failed"));
        }
        let _ = Command::new("git")
            .args(["config", "user.name", "Shipwright Agent"])
            .current_dir(&dir)
            .output();
        let _ = Command::new("git")
            .args(["config", "user.email", "shipwright@local"])
            .current_dir(&dir)
            .output();

        let co = Command::new("git")
            .args([
                "checkout",
                "-B",
                source_branch,
                &format!("origin/{source_branch}"),
            ])
            .current_dir(&dir)
            .output()?;
        if !co.status.success() {
            return Err(anyhow!(
                "git checkout {source_branch} failed: {}",
                String::from_utf8_lossy(&co.stderr)
            ));
        }

        let merged = Command::new("git")
            .args([
                "merge",
                "--no-commit",
                "--no-ff",
                &format!("origin/{target_branch}"),
            ])
            .current_dir(&dir)
            .output()?;

        let unmerged = Command::new("git")
            .args(["diff", "--name-only", "--diff-filter=U"])
            .current_dir(&dir)
            .output()?;
        let files: Vec<String> = String::from_utf8_lossy(&unmerged.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();

        anyhow::ensure!(
            merged.status.success() || !files.is_empty(),
            "git merge failed without conflict details"
        );
        let mut excerpts = Vec::new();
        for f in &files {
            if let Ok(content) = std::fs::read_to_string(dir.join(f)) {
                let mut hunks = Vec::new();
                let lines: Vec<&str> = content.lines().collect();
                let mut i = 0;
                while i < lines.len() {
                    if lines[i].starts_with("<<<<<<<") {
                        let start = i.saturating_sub(2);
                        let mut end = (i + 1).min(lines.len());
                        while end < lines.len() && !lines[end].starts_with(">>>>>>>") {
                            end += 1;
                        }
                        end = (end + 3).min(lines.len());
                        let snippet = lines[start..end]
                            .iter()
                            .enumerate()
                            .map(|(off, ln)| format!("{:>4}: {ln}", start + off + 1))
                            .collect::<Vec<_>>()
                            .join("\n");
                        hunks.push(snippet);
                        i = end;
                    } else {
                        i += 1;
                    }
                }
                let joined = hunks.join("\n---\n");
                excerpts.push((f.clone(), joined.chars().take(2400).collect()));
            }
        }
        Ok((dir, files, excerpts))
    }

    pub fn files_with_conflict_markers(&self, workspace: &Path, files: &[String]) -> Vec<String> {
        let mut dirty = Vec::new();
        for rel in files {
            if let Ok(content) = std::fs::read_to_string(workspace.join(rel)) {
                if content.lines().any(|l| {
                    l.starts_with("<<<<<<<") || l.starts_with("=======") || l.starts_with(">>>>>>>")
                }) {
                    dirty.push(rel.clone());
                }
            }
        }
        dirty
    }

    pub fn commit_and_push_merge(
        &self,
        workspace: &Path,
        branch: &str,
        commit_msg: &str,
    ) -> Result<String> {
        let add = Command::new("git")
            .args(["add", "-A"])
            .current_dir(workspace)
            .output()?;
        if !add.status.success() {
            return Err(anyhow!(
                "git add failed: {}",
                String::from_utf8_lossy(&add.stderr)
            ));
        }
        let commit = Command::new("git")
            .args(["commit", "-m", commit_msg])
            .current_dir(workspace)
            .output()?;
        if !commit.status.success() {
            return Err(anyhow!(
                "git commit failed: {}",
                String::from_utf8_lossy(&commit.stderr)
            ));
        }
        let push = Command::new("git")
            .args(["push", "origin", &format!("HEAD:refs/heads/{branch}")])
            .current_dir(workspace)
            .output()?;
        if !push.status.success() {
            return Err(anyhow!(
                "git push rejected, check the branch head before retrying"
            ));
        }
        let sha_out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(workspace)
            .output()?;
        Ok(String::from_utf8_lossy(&sha_out.stdout).trim().to_string())
    }

    pub fn git_diff_all(&self, workspace: &Path) -> String {
        let mut diff = Command::new("git")
            .args(["diff", "--no-color", "HEAD", "--"])
            .current_dir(workspace)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();

        let untracked = Command::new("git")
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .current_dir(workspace)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        for rel in untracked.split('\0') {
            if rel.is_empty() || is_test_cache(rel) {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(workspace.join(rel)) {
                diff.push_str(&format!("\n--- /dev/null\n+++ b/{rel}\n"));
                for line in content.lines() {
                    diff.push('+');
                    diff.push_str(line);
                    diff.push('\n');
                }
            }
        }
        diff
    }

    #[allow(dead_code)]
    pub fn git_diff(&self, workspace: &Path) -> String {
        self.git_diff_all(workspace)
    }
}

fn is_test_cache(path: &str) -> bool {
    path.split('/')
        .any(|p| matches!(p, ".pytest_cache" | "__pycache__"))
        || path.ends_with(".pyc")
}

fn empty_test_run(command: &str, text: &str) -> bool {
    if text.contains("Ran 0 tests")
        || text.contains("no tests ran")
        || text.contains("No tests found")
    {
        return true;
    }
    if command.starts_with("cargo test") {
        let counts: Vec<_> = text
            .lines()
            .filter_map(|l| {
                l.strip_prefix("test result: ok. ")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .collect();
        return !counts.is_empty() && counts.iter().all(|n| *n == 0);
    }
    if command.starts_with("go test") {
        return text.contains("[no test files]")
            && !text
                .lines()
                .any(|l| l.starts_with("ok ") || l.starts_with("ok\t"));
    }
    if command.contains("pytest") && !text.contains(" passed") {
        return text.contains(" skipped") || text.contains(" deselected");
    }
    false
}

fn walk_dir(root: &Path, current: &Path, out: &mut Vec<String>) {
    let entries = match std::fs::read_dir(current) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if !IGNORED_DIRS.contains(&name.as_str()) {
                walk_dir(root, &path, out);
            }
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_surgical_edit_read_and_grep() {
        let tmp = std::env::temp_dir().join(format!("sw_sbx_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let sbx = SandboxManager::new(tmp.clone(), "http://127.0.0.1:8088");
        sbx.write_file(&tmp, "app.py", "def add(a, b):\n    return a - b\n")
            .unwrap();

        let numbered = sbx.read_file(&tmp, "app.py", Some(1), Some(10)).unwrap();
        assert!(numbered.contains("2:     return a - b"));

        assert!(sbx
            .edit_file(&tmp, "app.py", "return a * b", "return a + b")
            .is_err());
        let msg = sbx
            .edit_file(&tmp, "app.py", "    return a - b", "    return a + b")
            .unwrap();
        assert!(msg.contains("Successfully edited app.py"));

        let hits = sbx.grep_search(&tmp, r"a \+ b").unwrap();
        assert!(hits.contains("app.py:2:"));

        assert!(sbx.edit_file(&tmp, "../escape.py", "a", "b").is_err());

        // Multi-language test detection
        assert_eq!(
            sbx.detect_test_command(&["Cargo.toml".into()]),
            vec!["cargo", "test"]
        );
        assert_eq!(
            sbx.detect_test_command(&["go.mod".into()]),
            vec!["go", "test", "./..."]
        );
        assert_eq!(
            sbx.detect_test_command(&["package.json".into()]),
            vec!["npm", "test", "--", "--watch=false"]
        );

        // Conflict marker detection
        sbx.write_file(
            &tmp,
            "conflict.py",
            "a = 1\n<<<<<<< HEAD\nx = 1\n=======\nx = 2\n>>>>>>> main\n",
        )
        .unwrap();
        assert_eq!(
            sbx.files_with_conflict_markers(&tmp, &["conflict.py".into()]),
            vec!["conflict.py"]
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
