//! Focused repository tools. Git handles wildcards, ignored files and unified diff semantics.
use super::{SandboxManager, IGNORED_DIRS};
use anyhow::{anyhow, ensure, Context, Result};
use regex::{Regex, RegexBuilder};
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const MAX_HITS: usize = 40;

impl SandboxManager {
    pub fn glob_files(&self, root: &Path, pattern: &str) -> Result<Vec<String>> {
        let mut command = Command::new("git");
        command.current_dir(root).args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
        ]);
        if !pattern.is_empty() {
            ensure!(pattern.len() <= 512, "glob too long");
            command.arg(format!(":(glob){pattern}"));
        }
        let output = command.output()?;
        ensure!(
            output.status.success(),
            "Unable to list files. Check the glob and repository."
        );
        let mut files = std::str::from_utf8(&output.stdout)?
            .split('\0')
            .filter(|path| {
                !path.is_empty() && !path.split('/').any(|part| IGNORED_DIRS.contains(&part))
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        files.sort();
        files.dedup();
        Ok(files)
    }

    pub fn file_page(&self, root: &Path, pattern: &str, offset: usize) -> Result<String> {
        let files = self.glob_files(root, pattern)?;
        let mut output = format!("{} files · offset {offset}\n", files.len());
        for (i, path) in files.iter().enumerate().skip(offset) {
            if i - offset >= 120 || output.len() + path.len() > 5600 {
                output.push_str(&format!("More results: repeat with offset={i}."));
                break;
            }
            output.push_str(path);
            output.push('\n');
        }
        Ok(output)
    }

    pub(crate) fn search_source(&self, root: &Path, rel: &str) -> Option<String> {
        let file = root.join(rel);
        let meta = file.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            return None;
        }
        let contents = std::fs::read_to_string(self.resolve_safe_path(root, rel).ok()?).ok()?;
        (!contents.contains('\0')).then_some(contents)
    }

    pub fn grep(
        &self,
        root: &Path,
        query: &str,
        pattern: &str,
        literal: bool,
        case_sensitive: bool,
        context: usize,
    ) -> Result<String> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 1024,
            "Enter a search term up to 1024 bytes"
        );
        let expr = if literal {
            regex::escape(query)
        } else {
            query.to_string()
        };
        let re = RegexBuilder::new(&expr)
            .case_insensitive(!case_sensitive)
            .build()
            .context("Invalid expression. Try literal=true.")?;
        let files = if pattern.is_empty() {
            self.list_files(root)
        } else {
            self.glob_files(root, pattern)?
        };
        let mut out = String::new();
        let mut count = 0;
        let nearby = context.min(3);
        for rel in files {
            let Some(source) = self.search_source(root, &rel) else {
                continue;
            };
            let lines = source.lines().collect::<Vec<_>>();
            for (i, line) in lines.iter().enumerate() {
                if !re.is_match(line) {
                    continue;
                }
                if count >= MAX_HITS || out.len() > 5400 {
                    out.push_str("More matches. Narrow the glob or expression.");
                    return Ok(out);
                }
                count += 1;
                for (n, text) in lines
                    .iter()
                    .enumerate()
                    .take(i + nearby + 1)
                    .skip(i.saturating_sub(nearby))
                {
                    let sep = if i == n { ':' } else { '-' };
                    out.push_str(&format!(
                        "{rel}:{}{sep} {}\n",
                        n + 1,
                        text.chars().take(180).collect::<String>()
                    ));
                }
            }
        }
        if count == 0 {
            out.push_str("No matches")
        }
        Ok(out)
    }

    pub fn find_symbol(&self, root: &Path, symbol: &str, pattern: &str) -> Result<String> {
        ensure!(
            !symbol.is_empty()
                && symbol.len() <= 180
                && symbol
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$')),
            "Use a single symbol name"
        );
        let name = regex::escape(symbol);
        let definition = Regex::new(&format!(
            r"^\s*(?:(?:pub(?:\([^)]*\))?|export|default|async|static|const|unsafe|public|private|protected|abstract|final|declare|readonly|override)\s+)*(?:(?:def|fn|struct|type|enum|interface|class|mod|trait|impl|function|let|var|const|record|func(?:\s+\([^)]*\))?)\s+{name}(?:[^\w$]|$)|(?:[\w<>\[\],.?]+\s+)?{name}\s*\([^;]*\)\s*(?:->[^{{]+|:[^{{]+)?\s*[{{:])"
        ))?;
        let mut results = Vec::new();
        for path in self.glob_files(root, pattern)? {
            let Some(text) = self.search_source(root, &path) else {
                continue;
            };
            if !text.contains(symbol) {
                continue;
            }
            let lines = text.lines().collect::<Vec<_>>();
            for (i, line) in lines
                .iter()
                .enumerate()
                .filter(|(_, s)| definition.is_match(s))
            {
                let end = block_end(&lines, i, path.ends_with(".py"));
                results.push(format!(
                    "{path}:{}-{end}  {}",
                    i + 1,
                    line.trim().chars().take(180).collect::<String>()
                ));
                if results.len() >= 20 {
                    results.push("More results. Restrict glob.".into());
                    return Ok(results.join("\n"));
                }
            }
        }
        if results.is_empty() {
            return Ok("No declaration found. Try grep_search for references.".into());
        }
        Ok(results.join("\n"))
    }

    /// Apply one all-or-nothing text patch. No mode changes, deletes or moves in this workflow.
    pub fn apply_patch(
        &self,
        root: &Path,
        patch: &str,
        read: &HashSet<String>,
    ) -> Result<Vec<String>> {
        ensure!(
            !patch.trim().is_empty() && patch.len() <= 128 * 1024,
            "Supply a unified diff up to 128 KiB"
        );
        ensure!(
            !patch.lines().any(|l| [
                "rename ",
                "copy ",
                "old mode ",
                "new mode ",
                "deleted file mode ",
                "+++ /dev/null",
                "GIT binary patch",
                "Binary files "
            ]
            .iter()
            .any(|s| l.starts_with(s))
                || l.starts_with("new file mode ") && l != "new file mode 100644"),
            "Only text additions and edits are supported"
        );
        let input = if patch.ends_with('\n') {
            patch.to_owned()
        } else {
            format!("{patch}\n")
        };
        let apply = |options: &[&str]| -> Result<Vec<u8>> {
            let mut child = Command::new("git")
                .current_dir(root)
                .args(["apply", "--whitespace=nowarn"])
                .args(options)
                .arg("-")
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let written = child
                .stdin
                .take()
                .context("git apply stdin")?
                .write_all(input.as_bytes());
            let out = child.wait_with_output()?;
            if !out.status.success() {
                return Err(anyhow!(
                    "Patch not applied. {}",
                    String::from_utf8_lossy(&out.stderr)
                        .chars()
                        .take(900)
                        .collect::<String>()
                ));
            }
            written?;
            Ok(out.stdout)
        };
        let stat = apply(&["--check", "--numstat", "-z"])?;
        let mut files = Vec::new();
        for row in std::str::from_utf8(&stat)?
            .split('\0')
            .filter(|v| !v.is_empty())
        {
            let mut parts = row.splitn(3, '\t');
            ensure!(
                parts.next() != Some("-") && parts.next() != Some("-"),
                "Binary patches are not supported"
            );
            let path = parts.next().context("Missing patch path")?;
            let target = self.resolve_safe_path(root, path)?;
            ensure!(
                !target.exists() || read.contains(path),
                "Read {path} before patching it"
            );
            files.push(path.to_owned());
        }
        ensure!(!files.is_empty(), "Patch contains no file changes");
        apply(&[])?;
        Ok(files)
    }
}

// A navigation hint for indented and braced declarations, not a parser.
fn block_end(lines: &[&str], start: usize, python: bool) -> usize {
    let indent = |s: &str| s.len() - s.trim_start().len();
    let base = indent(lines[start]);
    let mut depth = 0i32;
    let mut opened = false;
    let mut end = start + 1;
    for (i, line) in lines.iter().enumerate().skip(start) {
        if line.trim().is_empty() {
            continue;
        }
        if python {
            if i > start && indent(line) <= base && !line.trim_start().starts_with(')') {
                break;
            }
        } else {
            for ch in line.chars() {
                if ch == '{' {
                    opened = true;
                    depth += 1
                }
                if ch == '}' {
                    depth -= 1
                }
            }
            if opened && depth <= 0 || (!opened && line.trim_end().ends_with(';')) {
                return i + 1;
            }
            if !opened && i > start + 5 {
                return start + 1;
            }
        }
        end = i + 1;
    }
    end
}

#[cfg(all(test, feature = "integration"))]
mod tests {
    use super::*;
    use std::fs;
    fn workspace() -> (tempfile::TempDir, SandboxManager) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        fs::create_dir(root.join("src")).unwrap();
        let sbx = SandboxManager::new(root.to_owned(), "http://localhost");
        (temp, sbx)
    }

    #[test]
    fn glob_symbols_and_grep_reach_files_past_the_first_page() {
        let (tmp, sbx) = workspace();
        let root = tmp.path();
        for i in 0..430 {
            fs::write(root.join(format!("src/{i}.py")), "# sample\n").unwrap()
        }
        fs::write(
            root.join("src/z.py"),
            "def total(a, b):\n    return a + b\n\ndef later():\n    return 1\n",
        )
        .unwrap();
        fs::write(
            root.join("src/z.rs"),
            "pub async fn load_user() {\n  inspect();\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("src/z.ts"),
            "export const handler = async () => {\n  return true;\n};\n",
        )
        .unwrap();
        fs::write(
            root.join("src/z.go"),
            "func (w *Worker) Process() bool {\n  return true\n}\n",
        )
        .unwrap();
        assert_eq!(sbx.glob_files(root, "**/*.py").unwrap().len(), 431);
        assert!(sbx
            .file_page(root, "src/*.py", 425)
            .unwrap()
            .contains("src/z.py"));
        assert!(sbx
            .find_symbol(root, "total", "")
            .unwrap()
            .contains("src/z.py:1-2"));
        assert!(sbx
            .find_symbol(root, "load_user", "**/*.rs")
            .unwrap()
            .contains("src/z.rs:1-3"));
        assert!(sbx
            .find_symbol(root, "handler", "")
            .unwrap()
            .contains("src/z.ts:1-3"));
        assert!(sbx
            .find_symbol(root, "Process", "")
            .unwrap()
            .contains("src/z.go:1-3"));
        let context = sbx.grep(root, "a + b", "**/*.py", true, true, 1).unwrap();
        assert!(context.contains("src/z.py:2:") && context.contains("1- def total"));
        assert!(sbx.grep_search(root, "later").unwrap().contains("z.py:4"));
    }

    #[test]
    fn unified_patch_is_atomic_and_keeps_non_ascii_file_names() {
        let (tmp, sbx) = workspace();
        let root = tmp.path();
        for name in ["src/a.py", "src/b.py"] {
            fs::write(root.join(name), "a\nb\nc\n").unwrap()
        }
        let change = |name: &str| {
            format!("--- a/src/{name}.py\n+++ b/src/{name}.py\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n")
        };
        let both = change("a") + &change("b");
        let mut read = HashSet::from(["src/a.py".to_owned()]);
        assert!(sbx.apply_patch(root, &both, &read).is_err());
        read.insert("src/b.py".to_owned());
        assert!(sbx
            .apply_patch(
                root,
                &(change("a") + &change("b").replace("-b", "-wrong")),
                &read
            )
            .is_err());
        assert_eq!(
            fs::read_to_string(root.join("src/a.py")).unwrap(),
            "a\nb\nc\n"
        );
        assert_eq!(sbx.apply_patch(root, &both, &read).unwrap().len(), 2);
        for name in &read {
            assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "a\nB\nc\n")
        }
        let text = "x\n".repeat(204) + "end_of_new_file\n";
        fs::write(root.join("src/中文 文件.py"), text).unwrap();
        assert!(sbx
            .changed_files(root)
            .unwrap()
            .contains(&"src/中文 文件.py".into()));
        assert!(sbx.git_diff_all(root).contains("+end_of_new_file"));
    }

    #[test]
    fn reject_known_empty_runs_without_rejecting_empty_doc_test_suites() {
        use super::super::empty_test_run;
        assert!(empty_test_run(
            "cargo test --locked",
            "test result: ok. 0 passed; 0 failed;"
        ));
        assert!(!empty_test_run(
            "cargo test",
            "test result: ok. 2 passed; 0 failed;\ntest result: ok. 0 passed; 0 failed;"
        ));
        assert!(empty_test_run("go test ./...", "?  foo [no test files]"));
        assert!(!empty_test_run(
            "go test ./...",
            "?  foo [no test files]\nok\tbar 0.02s"
        ));
        assert!(empty_test_run("python3 -m pytest -q", "3 skipped in 0.4s"));
    }
}
