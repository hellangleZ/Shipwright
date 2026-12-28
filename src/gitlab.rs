use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use reqwest::Client;
use serde_json::{json, Value};
use url::Url;

use crate::config::Config;

pub struct GitLabClient {
    base_url: String,
    public_url: String,
    token: String,
    http: Client,
    pool: Option<sqlx::PgPool>,
}

impl GitLabClient {
    pub fn with_pool(mut self, pool: sqlx::PgPool) -> Self {
        self.pool = Some(pool);
        self
    }
    async fn github(&self, pid: i64) -> Result<Option<crate::github::Github>> {
        if pid < crate::github::FIRST {
            return Ok(None);
        }
        Ok(Some(
            crate::github::Github::load(
                self.pool
                    .as_ref()
                    .ok_or_else(|| anyhow!("missing provider database"))?,
                pid,
            )
            .await?,
        ))
    }
    pub async fn clone_url(&self, pid: i64, path: &str) -> Result<String> {
        if let Some(g) = self.github(pid).await? {
            return g.clone_url();
        }
        Ok(self.authenticated_clone_url(path))
    }
    pub async fn writable_pr(&self, pid: i64, n: i64) -> Result<()> {
        if let Some(g) = self.github(pid).await? {
            anyhow::ensure!(
                g.pull(n, false).await?["fork"] == false,
                "fork branches are read-only"
            )
        }
        Ok(())
    }
    pub fn new(cfg: &Config) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("gitlab http client");
        Self {
            base_url: cfg.gitlab_url.trim_end_matches('/').to_string(),
            public_url: cfg.gitlab_public_url.trim_end_matches('/').to_string(),
            token: cfg.gitlab_token.clone(),
            http,
            pool: None,
        }
    }

    pub fn rewrite_public_url(&self, raw: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        if let (Ok(u), Ok(pub_u)) = (Url::parse(raw), Url::parse(&self.public_url)) {
            if Url::parse(&self.base_url).is_ok_and(|b| b.origin() != u.origin()) {
                return raw.into();
            }
            let from = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""))
                + &u.port().map(|p| format!(":{p}")).unwrap_or_default();
            let to = format!("{}://{}", pub_u.scheme(), pub_u.host_str().unwrap_or(""))
                + &pub_u.port().map(|p| format!(":{p}")).unwrap_or_default();
            return raw.replacen(&from, &to, 1);
        }
        raw.to_string()
    }

    pub fn authenticated_clone_url(&self, path_with_namespace: &str) -> String {
        if let Ok(u) = Url::parse(&self.base_url) {
            let host_port = format!(
                "{}{}",
                u.host_str().unwrap_or("127.0.0.1"),
                u.port().map(|p| format!(":{p}")).unwrap_or_default()
            );
            return format!(
                "{}://oauth2:{}@{}/{}.git",
                u.scheme(),
                self.token,
                host_port,
                path_with_namespace
            );
        }
        format!("{}/{path_with_namespace}.git", self.base_url)
    }

    async fn get_json(&self, path: &str) -> Result<Value> {
        let url = format!("{}/api/v4{path}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("PRIVATE-TOKEN", &self.token)
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "GitLab GET {path} HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        Ok(serde_json::from_str(&txt)?)
    }

    async fn get_text(&self, path: &str) -> Result<String> {
        let url = format!("{}/api/v4{path}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("PRIVATE-TOKEN", &self.token)
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "GitLab GET {path} HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        Ok(txt)
    }

    async fn post_json(&self, path: &str, body: Value) -> Result<Value> {
        let url = format!("{}/api/v4{path}", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("PRIVATE-TOKEN", &self.token)
            .json(&body)
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "GitLab POST {path} HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        if txt.trim().is_empty() {
            return Ok(json!({}));
        }
        Ok(serde_json::from_str(&txt)?)
    }

    async fn put_json(&self, path: &str, body: Value) -> Result<Value> {
        let url = format!("{}/api/v4{path}", self.base_url);
        let resp = self
            .http
            .put(&url)
            .header("PRIVATE-TOKEN", &self.token)
            .json(&body)
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "GitLab PUT {path} HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        if txt.trim().is_empty() {
            return Ok(json!({}));
        }
        Ok(serde_json::from_str(&txt)?)
    }

    pub async fn health(&self) -> Value {
        let t = Instant::now();
        match self.get_json("/user").await {
            Ok(u) => json!({
                "ok": true,
                "username": u["username"],
                "url": self.public_url,
                "latency_ms": t.elapsed().as_millis()
            }),
            Err(e) => json!({"ok": false, "url": self.public_url, "error": e.to_string()}),
        }
    }

    pub async fn list_projects(&self) -> Result<Vec<Value>> {
        let val = self
            .get_json("/projects?membership=true&order_by=last_activity_at&per_page=50")
            .await?;
        let mut items = val.as_array().cloned().unwrap_or_default();
        for p in &mut items {
            if let Some(w) = p["web_url"].as_str() {
                p["web_url"] = Value::String(self.rewrite_public_url(w));
            }
        }
        Ok(items)
    }

    pub async fn get_project(&self, project_id: i64) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.project().await;
        }
        let mut p = self.get_json(&format!("/projects/{project_id}")).await?;
        if let Some(w) = p["web_url"].as_str() {
            p["web_url"] = Value::String(self.rewrite_public_url(w));
        }
        Ok(p)
    }

    pub async fn ensure_webhook(
        &self,
        project_id: i64,
        callback_url: &str,
        secret: &str,
    ) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.hook(callback_url).await;
        }
        let hooks = self
            .get_json(&format!("/projects/{project_id}/hooks"))
            .await?;
        if let Some(arr) = hooks.as_array() {
            for h in arr {
                if h["url"].as_str() == Some(callback_url) {
                    return Ok(h.clone());
                }
            }
        }
        self.post_json(
            &format!("/projects/{project_id}/hooks"),
            json!({
                "url": callback_url,
                "token": secret,
                "push_events": true,
                "merge_requests_events": true,
                "pipeline_events": true,
                "job_events": true,
                "issues_events": true,
                "enable_ssl_verification": false
            }),
        )
        .await
    }

    pub async fn list_tree(&self, project_id: i64, git_ref: &str) -> Result<Vec<Value>> {
        if let Some(g) = self.github(project_id).await? {
            return g.tree(git_ref).await;
        }
        let enc_ref = urlencoding::encode(git_ref);
        let mut files = Vec::new();
        for page in 1..=100 {
            let batch = self
                .get_json(&format!(
                    "/projects/{project_id}/repository/tree?ref={enc_ref}&recursive=true&per_page=100&page={page}"
                ))
                .await?;
            let arr = batch
                .as_array()
                .cloned()
                .ok_or_else(|| anyhow!("invalid repository tree"))?;
            let len = arr.len();
            for item in arr {
                if item["type"].as_str() == Some("blob") {
                    files.push(item);
                }
            }
            if len < 100 {
                return Ok(files);
            }
        }
        Err(anyhow!(
            "repository tree exceeds 10,000 entries, use a built image"
        ))
    }

    pub async fn get_raw_file(
        &self,
        project_id: i64,
        file_path: &str,
        git_ref: &str,
    ) -> Result<String> {
        if let Some(g) = self.github(project_id).await? {
            return g
                .raw(&format!(
                    "/contents/{}?ref={}",
                    file_path
                        .split('/')
                        .map(|p| urlencoding::encode(p).into_owned())
                        .collect::<Vec<_>>()
                        .join("/"),
                    urlencoding::encode(git_ref)
                ))
                .await;
        }
        let enc_path = urlencoding::encode(file_path);
        let enc_ref = urlencoding::encode(git_ref);
        self.get_text(&format!(
            "/projects/{project_id}/repository/files/{enc_path}/raw?ref={enc_ref}"
        ))
        .await
    }

    pub async fn get_commit(&self, project_id: i64, git_ref: &str) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.commit(git_ref).await;
        }
        let enc_ref = urlencoding::encode(git_ref);
        self.get_json(&format!(
            "/projects/{project_id}/repository/commits/{enc_ref}"
        ))
        .await
    }

    pub async fn commit_files(
        &self,
        project_id: i64,
        branch: &str,
        start_sha: &str,
        commit_message: &str,
        actions: Vec<Value>,
    ) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.write(branch, start_sha, commit_message, actions).await;
        }
        self.post_json(
            &format!("/projects/{project_id}/repository/commits"),
            json!({
                "branch": branch,
                "start_sha": start_sha,
                "commit_message": commit_message,
                "actions": actions
            }),
        )
        .await
    }

    pub async fn require_head(&self, pid: i64, branch: &str, expected: &str) -> Result<()> {
        anyhow::ensure!(
            !expected.is_empty() && self.get_commit(pid, branch).await?["id"] == expected,
            "branch changed since validation"
        );
        Ok(())
    }

    pub async fn merge_merge_request(
        &self,
        project_id: i64,
        mr_iid: i64,
        sha: &str,
        commit_message: Option<&str>,
    ) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.merge(mr_iid, sha, commit_message).await;
        }
        let mut body = json!({
            "sha":sha,
            "should_remove_source_branch": false
        });
        if let Some(msg) = commit_message.filter(|s| !s.trim().is_empty()) {
            body["merge_commit_message"] = Value::String(msg.trim().to_string());
        }
        let mut mr = self
            .put_json(
                &format!("/projects/{project_id}/merge_requests/{mr_iid}/merge"),
                body,
            )
            .await?;
        if let Some(w) = mr["web_url"].as_str() {
            mr["web_url"] = Value::String(self.rewrite_public_url(w));
        }
        Ok(mr)
    }

    pub async fn close_merge_request(&self, project_id: i64, mr_iid: i64) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.close(mr_iid).await;
        }
        let mut mr = self
            .put_json(
                &format!("/projects/{project_id}/merge_requests/{mr_iid}"),
                json!({"state_event": "close"}),
            )
            .await?;
        if let Some(w) = mr["web_url"].as_str() {
            mr["web_url"] = Value::String(self.rewrite_public_url(w));
        }
        Ok(mr)
    }

    pub async fn matching_merge_requests(&self, pid: i64, sha: &str) -> Result<Vec<Value>> {
        if let Some(g) = self.github(pid).await? {
            return g.matching_pulls(sha).await;
        }
        let mut matches = Vec::new();
        for page in 1..=31 {
            let rows = self.mr_page(pid, "opened", page).await?;
            let done = rows.len() < 30;
            matches.extend(rows.into_iter().filter(|r| r["sha"] == sha));
            if done {
                return Ok(matches);
            }
        }
        Err(anyhow!("open MR list exceeds pagination limit"))
    }
    pub async fn mr_page(&self, project_id: i64, state: &str, page: u32) -> Result<Vec<Value>> {
        if let Some(g) = self.github(project_id).await? {
            return if page == 1 {
                g.pulls(state).await
            } else {
                g.pull_page(state, page).await
            };
        }
        let val = self
            .get_json(&format!(
                "/projects/{project_id}/merge_requests?state={state}&per_page=30&page={page}"
            ))
            .await?;
        let mut items = val.as_array().cloned().unwrap_or_default();
        for mr in &mut items {
            if let Some(w) = mr["web_url"].as_str() {
                mr["web_url"] = Value::String(self.rewrite_public_url(w));
            }
        }
        Ok(items)
    }

    pub async fn get_merge_request(&self, project_id: i64, mr_iid: i64) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.pull(mr_iid, false).await;
        }
        self.get_json(&format!("/projects/{project_id}/merge_requests/{mr_iid}"))
            .await
    }

    pub async fn get_merge_request_changes(&self, project_id: i64, mr_iid: i64) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.pull(mr_iid, true).await;
        }
        let mut mr = self
            .get_json(&format!(
                "/projects/{project_id}/merge_requests/{mr_iid}/changes"
            ))
            .await?;
        if let Some(w) = mr["web_url"].as_str() {
            mr["web_url"] = Value::String(self.rewrite_public_url(w));
        }
        let has_changes = mr["changes"]
            .as_array()
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if !has_changes {
            if let Ok(diffs) = self
                .get_json(&format!(
                    "/projects/{project_id}/merge_requests/{mr_iid}/diffs"
                ))
                .await
            {
                if diffs.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
                    mr["changes"] = diffs;
                }
            }
        }
        let still_empty = mr["changes"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(true);
        if still_empty {
            let from = mr["target_branch"].as_str().unwrap_or("main");
            let to = mr["source_branch"].as_str().unwrap_or("");
            if !to.is_empty() {
                let cmp_path = format!(
                    "/projects/{project_id}/repository/compare?from={}&to={}",
                    urlencoding::encode(from),
                    urlencoding::encode(to)
                );
                if let Ok(cmp) = self.get_json(&cmp_path).await {
                    if let Some(diffs) = cmp.get("diffs") {
                        mr["changes"] = diffs.clone();
                    }
                }
            }
        }
        Ok(mr)
    }

    pub async fn create_merge_request(
        &self,
        project_id: i64,
        source_branch: &str,
        target_branch: &str,
        title: &str,
        description: &str,
    ) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g.create(json!({"head":source_branch,"base":target_branch,"title":title,"body":description})).await;
        }
        let mut mr = self
            .post_json(
                &format!("/projects/{project_id}/merge_requests"),
                json!({
                    "source_branch": source_branch,
                    "target_branch": target_branch,
                    "title": title,
                    "description": description,
                    "remove_source_branch": true
                }),
            )
            .await?;
        if let Some(w) = mr["web_url"].as_str() {
            mr["web_url"] = Value::String(self.rewrite_public_url(w));
        }
        Ok(mr)
    }

    pub async fn comment_merge_request(
        &self,
        project_id: i64,
        mr_iid: i64,
        body: &str,
    ) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            return g
                .post(&format!("/issues/{mr_iid}/comments"), json!({"body":body}))
                .await;
        }
        self.post_json(
            &format!("/projects/{project_id}/merge_requests/{mr_iid}/notes"),
            json!({"body": body}),
        )
        .await
    }

    pub async fn review_note(&self, pid: i64, iid: i64, marker: &str) -> Result<Option<i64>> {
        if let Some(g) = self.github(pid).await? {
            return g.find_review_comment(iid, marker).await;
        }
        for page in 1..=31 {
            let value = self
                .get_json(&format!(
                    "/projects/{pid}/merge_requests/{iid}/notes?per_page=100&page={page}"
                ))
                .await?;
            let rows = value
                .as_array()
                .ok_or_else(|| anyhow!("could not verify existing comments"))?;
            if let Some(id) = rows
                .iter()
                .find(|r| r["body"].as_str().is_some_and(|b| b.contains(marker)))
                .and_then(|r| r["id"].as_i64())
            {
                return Ok(Some(id));
            }
            if rows.len() < 100 {
                return Ok(None);
            }
        }
        Err(anyhow!("comment history is incomplete"))
    }
    pub async fn set_commit_status(
        &self,
        project_id: i64,
        sha: &str,
        state: &str,
        name: &str,
        description: &str,
        target_url: Option<&str>,
    ) -> Result<()> {
        if let Some(g) = self.github(project_id).await? {
            g.status(sha, state, name, description, target_url).await?;
            return Ok(());
        }
        anyhow::ensure!(!sha.is_empty(), "missing commit SHA");
        let desc: String = description.chars().take(240).collect();
        let mut body = json!({
            "state": state,
            "name": name,
            "description": desc
        });
        if let Some(u) = target_url {
            body["target_url"] = Value::String(u.to_string());
        }
        self.post_json(&format!("/projects/{project_id}/statuses/{sha}"), body)
            .await?;
        Ok(())
    }

    pub async fn pipeline_for_sha(&self, pid: i64, sha: &str) -> Result<Value> {
        if let Some(g) = self.github(pid).await? {
            return g.gate(sha).await;
        }
        let rows = self
            .get_json(&format!(
                "/projects/{pid}/pipelines?sha={}&order_by=id&sort=desc&per_page=100",
                urlencoding::encode(sha)
            ))
            .await?;
        Ok(rows
            .as_array()
            .ok_or_else(|| anyhow!("invalid pipeline response"))?
            .iter()
            .filter(|p| {
                p["sha"] == sha
                    && !matches!(p["source"].as_str(), Some("external" | "parent_pipeline"))
            })
            .max_by_key(|p| p["id"].as_i64())
            .cloned()
            .unwrap_or(json!({"status":"missing"})))
    }

    pub async fn changes_for_sha(
        &self,
        pid: i64,
        base: Option<&str>,
        sha: &str,
    ) -> Result<Vec<Value>> {
        if let Some(g) = self.github(pid).await? {
            return g.changes(base, sha).await;
        }
        let to = urlencoding::encode(sha);
        if let Some(from) = base {
            let row = self
                .get_json(&format!(
                    "/projects/{pid}/repository/compare?from={}&to={to}&straight=true",
                    urlencoding::encode(from)
                ))
                .await?;
            anyhow::ensure!(
                row["compare_timeout"] != true && row["overflow"] != true,
                "incomplete GitLab comparison"
            );
            return row["diffs"]
                .as_array()
                .cloned()
                .ok_or_else(|| anyhow!("missing diff"));
        }
        let mut changes = Vec::new();
        for page in 1..=20 {
            let row = self
                .get_json(&format!(
                    "/projects/{pid}/repository/commits/{to}/diff?per_page=100&page={page}"
                ))
                .await?;
            let batch = row
                .as_array()
                .ok_or_else(|| anyhow!("missing commit diff"))?;
            changes.extend(batch.iter().cloned());
            if batch.len() < 100 {
                return Ok(changes);
            }
        }
        Err(anyhow!("diff truncated"))
    }

    pub async fn list_pipelines(&self, project_id: i64) -> Result<Vec<Value>> {
        if let Some(g) = self.github(project_id).await? {
            return g.runs(None).await;
        }
        let val = self
            .get_json(&format!("/projects/{project_id}/pipelines?per_page=20"))
            .await?;
        let mut items = val.as_array().cloned().unwrap_or_default();
        for p in &mut items {
            if let Some(w) = p["web_url"].as_str() {
                p["web_url"] = Value::String(self.rewrite_public_url(w));
            }
        }
        Ok(items)
    }

    pub async fn list_pipeline_jobs(
        &self,
        project_id: i64,
        pipeline_id: i64,
    ) -> Result<Vec<Value>> {
        if let Some(g) = self.github(project_id).await? {
            return g.jobs(pipeline_id).await;
        }
        let val = self
            .get_json(&format!(
                "/projects/{project_id}/pipelines/{pipeline_id}/jobs"
            ))
            .await?;
        let mut items = val.as_array().cloned().unwrap_or_default();
        for j in &mut items {
            if let Some(w) = j["web_url"].as_str() {
                j["web_url"] = Value::String(self.rewrite_public_url(w));
            }
        }
        Ok(items)
    }

    pub async fn get_job_trace(&self, project_id: i64, job_id: i64) -> Result<String> {
        if let Some(g) = self.github(project_id).await? {
            return g.raw(&format!("/actions/jobs/{job_id}/logs")).await;
        }
        self.get_text(&format!("/projects/{project_id}/jobs/{job_id}/trace"))
            .await
    }

    pub async fn retry_job(&self, project_id: i64, job_id: i64) -> Result<Value> {
        if let Some(g) = self.github(project_id).await? {
            g.post(&format!("/actions/jobs/{job_id}/rerun"), json!({}))
                .await?;
            return Ok(json!({"id":job_id,"status":"pending"}));
        }
        self.post_json(
            &format!("/projects/{project_id}/jobs/{job_id}/retry"),
            json!({}),
        )
        .await
    }

    pub async fn list_issues(&self, project_id: i64) -> Result<Vec<Value>> {
        if let Some(g) = self.github(project_id).await? {
            return g.issues().await;
        }
        let val = self
            .get_json(&format!(
                "/projects/{project_id}/issues?state=opened&per_page=20"
            ))
            .await?;
        let mut items = val.as_array().cloned().unwrap_or_default();
        for i in &mut items {
            if let Some(w) = i["web_url"].as_str() {
                i["web_url"] = Value::String(self.rewrite_public_url(w));
            }
        }
        Ok(items)
    }
}
