use anyhow::{anyhow, ensure, Result};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use sqlx::PgPool;
use url::Url;
use urlencoding::encode;
pub const FIRST: i64 = 4_000_000_000_000_000;
pub struct Github {
    http: Client,
    base: String,
    repo: String,
    token: String,
    secret: String,
    provider: String,
    pid: i64,
    remote: i64,
}
fn name_ok(v: &str) -> bool {
    v.split('/').count() == 2
        && v.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}
fn arr(v: &Value) -> Result<Vec<Value>> {
    v.as_array()
        .cloned()
        .ok_or_else(|| anyhow!("invalid GitHub list"))
}
fn status(v: &Value) -> &'static str {
    match v["conclusion"].as_str() {
        Some("success") => "success",
        Some("failure" | "timed_out" | "startup_failure" | "action_required") => "failed",
        Some(_) => "canceled",
        None => "running",
    }
}
fn run(mut v: Value) -> Value {
    v["status"] = json!(status(&v));
    v["sha"] = v["head_sha"].clone();
    v["ref"] = v["head_branch"].clone();
    v["web_url"] = v["html_url"].clone();
    v
}
fn pr(mut v: Value) -> Value {
    v["state"] = json!(if v["merged"] == true || !v["merged_at"].is_null() {
        "merged"
    } else if v["state"] == "open" {
        "opened"
    } else {
        "closed"
    });
    v["iid"] = v["number"].clone();
    v["source_branch"] = v["head"]["ref"].clone();
    v["target_branch"] = v["base"]["ref"].clone();
    v["fork"] = json!(
        v["head"]["repo"]["id"].is_null() || v["head"]["repo"]["id"] != v["base"]["repo"]["id"]
    );
    v["sha"] = v["head"]["sha"].clone();
    v["diff_refs"] = json!({"head_sha":v["sha"],"base_sha":v["base"]["sha"]});
    v["web_url"] = v["html_url"].clone();
    v["description"] = v["body"].clone();
    v["author"] = json!({"username":v["user"]["login"],"name":v["user"]["name"],"avatar_url":v["user"]["avatar_url"]});
    v["has_conflicts"] = json!(v["mergeable"] == false);
    v["detailed_merge_status"] = json!(if v["draft"] == true {
        "draft_status"
    } else if v["mergeable"] == false {
        "conflict"
    } else if v["mergeable"].is_null() {
        "checking"
    } else if v["mergeable_state"] == "blocked" {
        "not_approved"
    } else {
        "mergeable"
    });
    v
}
fn diff(v: &Value) -> Value {
    json!({"new_path":v["filename"],"old_path":v.get("previous_filename").unwrap_or(&v["filename"]),"new_file":v["status"]=="added","deleted_file":v["status"]=="removed","renamed_file":v["status"]=="renamed","changes":v["changes"],"diff":v["patch"].as_str().unwrap_or("")})
}
impl Github {
    async fn provider(pool: &PgPool, provider: &str, repo: &str) -> Result<Self> {
        ensure!(name_ok(repo), "expected owner/repository");
        let(base,token,secret):(String,String,String)=sqlx::query_as("SELECT api_url,token,webhook_secret FROM git_providers WHERE id=$1 AND kind='github' AND enabled").bind(provider).fetch_one(pool).await?;
        let url = Url::parse(&base)?;
        ensure!(
            url.scheme() == "https" || matches!(url.host_str(), Some("localhost" | "127.0.0.1")),
            "GitHub requires HTTPS"
        );
        ensure!(
            !token.is_empty() && !secret.is_empty(),
            "GitHub token and webhook secret are required"
        );
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(40))
            .user_agent(concat!("Shipwright/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base: format!("{}/repos/{repo}", base.trim_end_matches('/')),
            repo: repo.into(),
            token,
            secret,
            provider: provider.into(),
            pid: 0,
            remote: 0,
        })
    }
    pub async fn connect(pool: &PgPool, id: &str, repo: &str) -> Result<i64> {
        let gh = Self::provider(pool, id, repo).await?;
        let v = gh.get("").await?;
        let remote = v["id"]
            .as_i64()
            .filter(|x| *x > 0)
            .ok_or_else(|| anyhow!("missing repository id"))?;
        ensure!(
            repo.eq_ignore_ascii_case(v["full_name"].as_str().unwrap_or("")),
            "repository name mismatch"
        );
        Ok(sqlx::query_scalar("INSERT INTO github_projects(provider_id,remote_id,full_name) VALUES($1,$2,$3) ON CONFLICT(provider_id,remote_id) DO UPDATE SET full_name=EXCLUDED.full_name RETURNING pid").bind(id).bind(remote).bind(repo).fetch_one(pool).await?)
    }
    pub async fn load(pool: &PgPool, pid: i64) -> Result<Self> {
        let (id, repo, remote): (String, String, i64) = sqlx::query_as(
            "SELECT provider_id,full_name,remote_id FROM github_projects WHERE pid=$1",
        )
        .bind(pid)
        .fetch_one(pool)
        .await?;
        let mut g = Self::provider(pool, &id, &repo).await?;
        g.pid = pid;
        g.remote = remote;
        Ok(g)
    }
    pub fn clone_url(&self) -> Result<String> {
        let mut u = Url::parse(&self.base)?;
        ensure!(u.scheme() == "https", "HTTPS required for GitHub clone");
        if u.host_str() == Some("api.github.com") {
            u.set_host(Some("github.com"))?
        }
        u.set_path(&format!("/{}.git", self.repo));
        u.set_username("x-access-token")
            .map_err(|_| anyhow!("invalid origin"))?;
        u.set_password(Some(&self.token))
            .map_err(|_| anyhow!("invalid origin"))?;
        Ok(u.into())
    }
    async fn call(&self, m: Method, path: &str, b: Value, raw: bool) -> Result<String> {
        let mut r = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header(
                "Accept",
                if raw {
                    "application/vnd.github.raw+json"
                } else {
                    "application/vnd.github+json"
                },
            );
        if !b.is_null() {
            r = r.json(&b)
        }
        let res = r.send().await.map_err(|e| e.without_url())?;
        ensure!(
            res.status().is_success(),
            "GitHub returned HTTP {}",
            res.status()
        );
        Ok(res.text().await.map_err(|e| e.without_url())?)
    }
    pub async fn send(&self, m: Method, path: &str, b: Value) -> Result<Value> {
        let s = self.call(m, path, b, false).await?;
        if s.trim().is_empty() {
            Ok(json!({"ok":true}))
        } else {
            Ok(serde_json::from_str(&s)?)
        }
    }
    async fn get(&self, p: &str) -> Result<Value> {
        self.send(Method::GET, p, Value::Null).await
    }
    pub async fn post(&self, p: &str, b: Value) -> Result<Value> {
        self.send(Method::POST, p, b).await
    }
    pub async fn raw(&self, p: &str) -> Result<String> {
        self.call(Method::GET, p, Value::Null, true).await
    }
    pub async fn project(&self) -> Result<Value> {
        let mut v = self.get("").await?;
        ensure!(v["id"] == self.remote, "GitHub repository identity changed");
        v["id"] = json!(self.pid);
        v["path_with_namespace"] = v["full_name"].clone();
        v["web_url"] = v["html_url"].clone();
        v["http_url_to_repo"] = v["clone_url"].clone();
        Ok(v)
    }
    pub async fn hook(&self, callback: &str) -> Result<Value> {
        let mut url = Url::parse(callback)?;
        url.set_path("/webhooks/github");
        url.set_query(None);
        url.query_pairs_mut()
            .append_pair("provider", &self.provider);
        let b = json!({"name":"web","active":true,"events":["pull_request","push","workflow_run"],"config":{"url":url.as_str(),"content_type":"json","secret":self.secret,"insecure_ssl":"0"}});
        let hooks = self.pages("/hooks", "").await?;
        if let Some(id) = hooks
            .iter()
            .find(|h| h["config"]["url"] == url.as_str())
            .and_then(|h| h["id"].as_i64())
        {
            self.send(Method::PATCH, &format!("/hooks/{id}"), b).await
        } else {
            self.post("/hooks", b).await
        }
    }
    async fn pages(&self, p: &str, key: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        let sep = if p.contains('?') { '&' } else { '?' };
        for i in 1..=31 {
            let v = self.get(&format!("{p}{sep}per_page=100&page={i}")).await?;
            let rows = arr(if key.is_empty() { &v } else { &v[key] })?;
            let done = rows.len() < 100;
            out.extend(rows);
            if done {
                ensure!(
                    v["total_count"]
                        .as_u64()
                        .is_none_or(|n| n <= out.len() as u64),
                    "incomplete GitHub response"
                );
                return Ok(out);
            }
        }
        anyhow::bail!("GitHub list exceeds limit")
    }
    pub async fn tree(&self, r: &str) -> Result<Vec<Value>> {
        let v = self
            .get(&format!("/git/trees/{}?recursive=1", encode(r)))
            .await?;
        ensure!(v["truncated"] != true, "truncated GitHub tree");
        Ok(arr(&v["tree"])?
            .into_iter()
            .filter(|x| x["type"] == "blob")
            .map(|mut x| {
                x["id"] = x["sha"].clone();
                x
            })
            .collect())
    }
    pub async fn commit(&self, r: &str) -> Result<Value> {
        let mut v = self.get(&format!("/commits/{}", encode(r))).await?;
        v["id"] = v["sha"].clone();
        v["message"] = v["commit"]["message"].clone();
        v["title"] = json!(v["message"].as_str().unwrap_or("").lines().next());
        v["short_id"] = json!(v["sha"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(8)
            .collect::<String>());
        Ok(v)
    }
    pub async fn write(
        &self,
        branch: &str,
        sha: &str,
        msg: &str,
        actions: Vec<Value>,
    ) -> Result<Value> {
        let base = self.commit(sha).await?;
        ensure!(
            base["sha"] == sha && base["commit"]["tree"]["sha"].is_string(),
            "invalid base"
        );
        let mut entries = vec![];
        for a in actions {
            let mut e = json!({"path":a["file_path"],"mode":"100644","type":"blob"});
            match a["action"].as_str() {
                Some("delete") => e["sha"] = Value::Null,
                Some("create" | "update") => {
                    ensure!(
                        a["content"].is_string() && a["encoding"] != "base64",
                        "text changes only"
                    );
                    e["content"] = a["content"].clone()
                }
                _ => anyhow::bail!("unsupported file operation"),
            }
            entries.push(e)
        }
        let t = self
            .post(
                "/git/trees",
                json!({"base_tree":base["commit"]["tree"]["sha"],"tree":entries}),
            )
            .await?;
        let mut c = self
            .post(
                "/git/commits",
                json!({"tree":t["sha"],"message":msg,"parents":[sha]}),
            )
            .await?;
        ensure!(c["sha"].is_string(), "missing commit SHA");
        self.post(
            "/git/refs",
            json!({"ref":format!("refs/heads/{branch}"),"sha":c["sha"]}),
        )
        .await?;
        c["id"] = c["sha"].clone();
        Ok(c)
    }
    pub async fn pull(&self, n: i64, files: bool) -> Result<Value> {
        let mut v = pr(self.get(&format!("/pulls/{n}")).await?);
        if files {
            let rows = self.pages(&format!("/pulls/{n}/files"), "").await?;
            ensure!(v["changed_files"] == rows.len(), "incomplete PR diff");
            ensure!(
                self.get(&format!("/pulls/{n}")).await?["head"]["sha"] == v["sha"],
                "PR head changed"
            );
            v["changes"] = Value::Array(rows.iter().map(diff).collect())
        }
        Ok(v)
    }
    pub async fn pulls(&self, state: &str) -> Result<Vec<Value>> {
        self.pull_page(state, 1).await
    }
    pub async fn pull_page(&self, state: &str, page: u32) -> Result<Vec<Value>> {
        let filter = match state {
            "opened" => "open",
            "merged" => "closed",
            s => s,
        };
        Ok(arr(&self
            .get(&format!(
                "/pulls?state={}&per_page=100&page={page}",
                encode(filter)
            ))
            .await?)?
        .into_iter()
        .map(pr)
        .filter(|p| state == "all" || p["state"] == state)
        .collect())
    }
    pub async fn create(&self, b: Value) -> Result<Value> {
        Ok(pr(self.post("/pulls", b).await?))
    }
    pub async fn close(&self, n: i64) -> Result<Value> {
        Ok(pr(self
            .send(
                Method::PATCH,
                &format!("/pulls/{n}"),
                json!({"state":"closed"}),
            )
            .await?))
    }
    pub async fn merge(&self, n: i64, sha: &str, msg: Option<&str>) -> Result<Value> {
        let mut b = json!({"sha":sha});
        if let Some(m) = msg {
            b["commit_message"] = json!(m)
        }
        let v = self
            .send(Method::PUT, &format!("/pulls/{n}/merge"), b)
            .await?;
        ensure!(v["merged"] == true, "GitHub declined merge");
        Ok(json!({"state":"merged","iid":n,"merge_commit_sha":v["sha"]}))
    }
    pub async fn runs(&self, sha: Option<&str>) -> Result<Vec<Value>> {
        let rows = if let Some(s) = sha {
            self.pages(
                &format!("/actions/runs?head_sha={}", encode(s)),
                "workflow_runs",
            )
            .await?
        } else {
            arr(&self.get("/actions/runs?per_page=50").await?["workflow_runs"])?
        };
        Ok(rows.into_iter().map(run).collect())
    }
    pub async fn gate(&self, s: &str) -> Result<Value> {
        let mut rows = self.runs(Some(s)).await?;
        rows.sort_by_key(|v| std::cmp::Reverse(v["id"].as_i64()));
        let mut seen = std::collections::HashSet::new();
        let mut result = json!({"status":"missing"});
        for r in rows {
            if r["sha"] != s
                || !seen.insert((
                    r["workflow_id"].as_i64(),
                    r["event"].as_str().map(str::to_owned),
                ))
            {
                continue;
            }
            if r["status"] != "success" {
                return Ok(r);
            }
            if result["status"] == "missing" {
                result = r
            }
        }
        Ok(result)
    }
    pub async fn jobs(&self, id: i64) -> Result<Vec<Value>> {
        let r = self.get(&format!("/actions/runs/{id}")).await?;
        ensure!(
            r["head_repository"]["id"] == self.remote,
            "fork workflow cannot modify base repository"
        );
        let mut rows = self
            .pages(&format!("/actions/runs/{id}/jobs"), "jobs")
            .await?;
        for j in &mut rows {
            j["status"] = json!(status(j));
            j["commit"] = json!({"id":r["head_sha"]});
            j["ref"] = r["head_branch"].clone();
            j["web_url"] = j["html_url"].clone()
        }
        Ok(rows)
    }
    pub async fn changes(&self, b: Option<&str>, s: &str) -> Result<Vec<Value>> {
        let path = match b {
            Some(a) => format!("/compare/{}...{}", encode(a), encode(s)),
            None => format!("/commits/{}?per_page=100", encode(s)),
        };
        let v = self.get(&path).await?;
        let rows = arr(&v["files"])?;
        ensure!(
            rows.len() < if b.is_some() { 300 } else { 100 },
            "possibly truncated GitHub changes"
        );
        Ok(rows.iter().map(diff).collect())
    }
    pub async fn matching_pulls(&self, sha: &str) -> Result<Vec<Value>> {
        // Skip historical PRs. Match all open PRs with this head, including those past page one.
        let mut matches = Vec::new();
        for page in 1..=31 {
            let rows = self.pull_page("opened", page).await?;
            let done = rows.len() < 100;
            matches.extend(rows.into_iter().filter(|r| r["sha"] == sha));
            if done {
                return Ok(matches);
            }
        }
        anyhow::bail!("open PR list exceeds pagination limit")
    }
    pub async fn find_review_comment(&self, n: i64, marker: &str) -> Result<Option<i64>> {
        Ok(self
            .pages(&format!("/issues/{n}/comments"), "")
            .await?
            .iter()
            .find(|c| c["body"].as_str().is_some_and(|s| s.contains(marker)))
            .and_then(|c| c["id"].as_i64()))
    }
    pub async fn issues(&self) -> Result<Vec<Value>> {
        Ok(arr(&self.get("/issues?state=open&per_page=100").await?)?
            .into_iter()
            .filter(|x| x["pull_request"].is_null())
            .map(|mut x| {
                x["iid"] = x["number"].clone();
                x["description"] = x["body"].clone();
                x["web_url"] = x["html_url"].clone();
                x
            })
            .collect())
    }
    pub async fn status(
        &self,
        sha: &str,
        state: &str,
        name: &str,
        d: &str,
        url: Option<&str>,
    ) -> Result<Value> {
        let mut b = json!({"context":name,"state":match state{"success"=>"success","failed"=>"failure","canceled"=>"error",_=>"pending"},"description":d.chars().take(140).collect::<String>()});
        if let Some(u) = url {
            b["target_url"] = json!(u)
        }
        self.post(&format!("/statuses/{}", encode(sha)), b).await
    }
}
