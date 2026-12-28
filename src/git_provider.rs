use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::auth::constant_time_eq;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub kind: String, // "gitlab" | "github"
    pub name: String,
    pub api_url: String,
    pub public_url: String,
    pub token: String,
    pub webhook_secret: String,
    pub default_owner: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NormalizedRepo {
    pub provider_id: String,
    pub provider_kind: String,
    pub remote_id: String,
    pub full_name: String,
    pub default_branch: String,
    pub web_url: String,
    pub clone_url: String,
    pub private: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct NormalizedPr {
    pub number: i64,
    pub title: String,
    pub state: String,
    pub source_branch: String,
    pub target_branch: String,
    pub sha: String,
    pub author: String,
    pub web_url: String,
}

pub struct MultiGitClient {
    http: Client,
}

impl MultiGitClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(6))
            .user_agent("Shipwright-Control-Plane/3.0")
            .build()
            .expect("multi git http client");
        Self { http }
    }

    pub fn from_db_value(v: &Value) -> ProviderConfig {
        ProviderConfig {
            id: v["id"].as_str().unwrap_or("").to_string(),
            kind: v["kind"].as_str().unwrap_or("gitlab").to_lowercase(),
            name: v["name"].as_str().unwrap_or("").to_string(),
            api_url: v["api_url"]
                .as_str()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_string(),
            public_url: v["public_url"]
                .as_str()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_string(),
            token: v["token"].as_str().unwrap_or("").to_string(),
            webhook_secret: v["webhook_secret"].as_str().unwrap_or("").to_string(),
            default_owner: v["default_owner"].as_str().unwrap_or("").to_string(),
        }
    }

    pub async fn test_connection(&self, p: &ProviderConfig) -> Result<Value> {
        let t0 = Instant::now();
        match p.kind.as_str() {
            "gitlab" => {
                let url = format!("{}/api/v4/version", p.api_url);
                let resp = self
                    .http
                    .get(&url)
                    .header("PRIVATE-TOKEN", &p.token)
                    .send()
                    .await?;
                let st = resp.status();
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                if !st.is_success() {
                    return Err(anyhow!("GitLab HTTP {st}: {body}"));
                }
                Ok(
                    json!({"ok": true, "kind": "gitlab", "version": body["version"], "latency_ms": t0.elapsed().as_millis()}),
                )
            }
            "github" => {
                let url = format!("{}/user", p.api_url);
                let mut req = self
                    .http
                    .get(&url)
                    .header("Accept", "application/vnd.github+json");
                if !p.token.is_empty() {
                    req = req.bearer_auth(&p.token);
                }
                let resp = req.send().await?;
                let st = resp.status();
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                if !st.is_success() {
                    return Err(anyhow!(
                        "GitHub HTTP {st}: {}",
                        body["message"].as_str().unwrap_or("auth failed")
                    ));
                }
                Ok(
                    json!({"ok": true, "kind": "github", "login": body["login"], "latency_ms": t0.elapsed().as_millis()}),
                )
            }
            other => Err(anyhow!("Unsupported Git provider kind: {other}")),
        }
    }

    pub async fn list_repositories(&self, p: &ProviderConfig) -> Result<Vec<NormalizedRepo>> {
        match p.kind.as_str() {
            "gitlab" => {
                let url = format!(
                    "{}/api/v4/projects?membership=true&per_page=30&order_by=last_activity_at",
                    p.api_url
                );
                let resp = self
                    .http
                    .get(&url)
                    .header("PRIVATE-TOKEN", &p.token)
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    return Err(anyhow!("GitLab list repos HTTP {}", resp.status()));
                }
                let arr: Vec<Value> = resp.json().await?;
                Ok(arr
                    .into_iter()
                    .map(|it| NormalizedRepo {
                        provider_id: p.id.clone(),
                        provider_kind: "gitlab".into(),
                        remote_id: it["id"].to_string(),
                        full_name: it["path_with_namespace"].as_str().unwrap_or("").into(),
                        default_branch: it["default_branch"].as_str().unwrap_or("main").into(),
                        web_url: it["web_url"].as_str().unwrap_or("").into(),
                        clone_url: it["http_url_to_repo"].as_str().unwrap_or("").into(),
                        private: it["visibility"].as_str() == Some("private"),
                    })
                    .collect())
            }
            "github" => {
                let url = if !p.token.is_empty() {
                    format!("{}/user/repos?sort=updated&per_page=30", p.api_url)
                } else if !p.default_owner.is_empty() {
                    format!(
                        "{}/users/{}/repos?sort=updated&per_page=30",
                        p.api_url, p.default_owner
                    )
                } else {
                    return Err(anyhow!("GitHub provider requires token or default_owner"));
                };
                let mut req = self
                    .http
                    .get(&url)
                    .header("Accept", "application/vnd.github+json");
                if !p.token.is_empty() {
                    req = req.bearer_auth(&p.token);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    return Err(anyhow!("GitHub list repos HTTP {}", resp.status()));
                }
                let arr: Vec<Value> = resp.json().await?;
                Ok(arr
                    .into_iter()
                    .map(|it| NormalizedRepo {
                        provider_id: p.id.clone(),
                        provider_kind: "github".into(),
                        remote_id: it["id"].to_string(),
                        full_name: it["full_name"].as_str().unwrap_or("").into(),
                        default_branch: it["default_branch"].as_str().unwrap_or("main").into(),
                        web_url: it["html_url"].as_str().unwrap_or("").into(),
                        clone_url: it["clone_url"].as_str().unwrap_or("").into(),
                        private: it["private"].as_bool().unwrap_or(false),
                    })
                    .collect())
            }
            other => Err(anyhow!("Unsupported Git provider kind: {other}")),
        }
    }

    #[allow(dead_code)]
    pub async fn list_pull_requests(
        &self,
        p: &ProviderConfig,
        repo_full_name: &str,
    ) -> Result<Vec<NormalizedPr>> {
        match p.kind.as_str() {
            "github" => {
                let url = format!(
                    "{}/repos/{repo_full_name}/pulls?state=open&per_page=20",
                    p.api_url
                );
                let mut req = self
                    .http
                    .get(&url)
                    .header("Accept", "application/vnd.github+json");
                if !p.token.is_empty() {
                    req = req.bearer_auth(&p.token);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    return Err(anyhow!("GitHub pulls HTTP {}", resp.status()));
                }
                let arr: Vec<Value> = resp.json().await?;
                Ok(arr
                    .into_iter()
                    .map(|it| NormalizedPr {
                        number: it["number"].as_i64().unwrap_or(0),
                        title: it["title"].as_str().unwrap_or("").into(),
                        state: it["state"].as_str().unwrap_or("open").into(),
                        source_branch: it["head"]["ref"].as_str().unwrap_or("").into(),
                        target_branch: it["base"]["ref"].as_str().unwrap_or("main").into(),
                        sha: it["head"]["sha"].as_str().unwrap_or("").into(),
                        author: it["user"]["login"].as_str().unwrap_or("").into(),
                        web_url: it["html_url"].as_str().unwrap_or("").into(),
                    })
                    .collect())
            }
            "gitlab" => {
                let enc = urlencoding::encode(repo_full_name);
                let url = format!(
                    "{}/api/v4/projects/{enc}/merge_requests?state=opened&per_page=20",
                    p.api_url
                );
                let resp = self
                    .http
                    .get(&url)
                    .header("PRIVATE-TOKEN", &p.token)
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    return Err(anyhow!("GitLab MRs HTTP {}", resp.status()));
                }
                let arr: Vec<Value> = resp.json().await?;
                Ok(arr
                    .into_iter()
                    .map(|it| NormalizedPr {
                        number: it["iid"].as_i64().unwrap_or(0),
                        title: it["title"].as_str().unwrap_or("").into(),
                        state: it["state"].as_str().unwrap_or("opened").into(),
                        source_branch: it["source_branch"].as_str().unwrap_or("").into(),
                        target_branch: it["target_branch"].as_str().unwrap_or("main").into(),
                        sha: it["sha"].as_str().unwrap_or("").into(),
                        author: it["author"]["username"].as_str().unwrap_or("").into(),
                        web_url: it["web_url"].as_str().unwrap_or("").into(),
                    })
                    .collect())
            }
            other => Err(anyhow!("Unsupported Git provider kind: {other}")),
        }
    }
}

/// Verify GitHub X-Hub-Signature-256 header (`sha256=<hex>`)
pub fn verify_github_signature(secret: &str, body: &[u8], header_sig: &str) -> bool {
    let Some(hex_sig) = header_sig.strip_prefix("sha256=") else {
        return false;
    };
    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(body);
    let expected = hex::encode(mac.finalize().into_bytes());
    constant_time_eq(expected.as_bytes(), hex_sig.to_lowercase().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_github_webhook_hmac_verification() {
        let secret = "my-webhook-secret";
        let payload = br#"{"action":"opened","number":42}"#;
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(payload);
        let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert!(verify_github_signature(secret, payload, &sig));
        assert!(!verify_github_signature("wrong-secret", payload, &sig));
        assert!(!verify_github_signature(secret, payload, "sha256=deadbeef"));
    }
}
