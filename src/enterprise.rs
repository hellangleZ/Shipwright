use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;

use crate::auth::Principal;
use crate::config::Config;
use crate::db::Database;

type HmacSha256 = Hmac<Sha256>;

// ------------------------------------------------------------------
// Config DTOs persisted in SQLite policy_settings
// ------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitLabOAuthConfig {
    pub enabled: bool,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    pub redirect_uri: String,
    #[serde(default = "default_oauth_scopes")]
    pub scopes: String,
    #[serde(default = "default_role_dev")]
    pub default_role: String,
}

fn default_oauth_scopes() -> String {
    "read_user".to_string()
}
fn default_role_dev() -> String {
    "developer".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LdapConfig {
    pub enabled: bool,
    pub host: String,
    #[serde(default = "default_ldap_port")]
    pub port: u16,
    /// e.g. "uid={username},ou=users,dc=company,dc=com" or "{username}@corp.local"
    pub bind_dn_template: String,
    #[serde(default)]
    pub base_dn: String,
    #[serde(default = "default_role_dev")]
    pub default_role: String,
    #[serde(default = "default_ldap_timeout")]
    pub timeout_secs: u64,
}

fn default_ldap_port() -> u16 {
    389
}
fn default_ldap_timeout() -> u64 {
    6
}

impl Default for LdapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 389,
            bind_dn_template: "uid={username},ou=users,dc=example,dc=com".to_string(),
            base_dn: "dc=example,dc=com".to_string(),
            default_role: "developer".to_string(),
            timeout_secs: 6,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeishuConfig {
    pub enabled: bool,
    pub webhook_url: String,
    #[serde(default)]
    pub signing_secret: String,
    #[serde(default = "default_true_val")]
    pub notify_approval: bool,
    #[serde(default = "default_true_val")]
    pub notify_review: bool,
    #[serde(default = "default_true_val")]
    pub notify_heal: bool,
    #[serde(default = "default_true_val")]
    pub notify_rollback: bool,
    #[serde(default = "default_true_val")]
    pub notify_slo: bool,
}

fn default_true_val() -> bool {
    true
}

impl Default for FeishuConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_url: String::new(),
            signing_secret: String::new(),
            notify_approval: true,
            notify_review: true,
            notify_heal: true,
            notify_rollback: true,
            notify_slo: true,
        }
    }
}

// ------------------------------------------------------------------
// Fine-Grained Per-Repository RBAC
// ------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoPerm {
    Review,
    Merge,
    DeployStaging,
    DeployProd,
    Rollback,
    ManagePolicy,
}

impl RepoPerm {
    pub fn as_str(&self) -> &'static str {
        match self {
            RepoPerm::Review => "can_review",
            RepoPerm::Merge => "can_merge",
            RepoPerm::DeployStaging => "can_deploy_staging",
            RepoPerm::DeployProd => "can_deploy_prod",
            RepoPerm::Rollback => "can_rollback",
            RepoPerm::ManagePolicy => "can_manage_policy",
        }
    }
}

pub fn default_role_perms(role: &str) -> (bool, bool, bool, bool, bool, bool) {
    // (review, merge, deploy_staging, deploy_prod, rollback, manage_policy)
    match role.to_lowercase().as_str() {
        "admin" | "owner" => (true, true, true, true, true, true),
        "release_manager" | "sre" => (true, true, true, true, true, false),
        "maintainer" => (true, true, true, false, true, false),
        "developer" => (true, false, true, false, false, false),
        _ => (false, false, false, false, false, false), // viewer
    }
}

pub async fn check_repo_permission(
    db: &Database,
    user: &Principal,
    gitlab_project_id: i64,
    perm: RepoPerm,
) -> Result<(), String> {
    if user.role.eq_ignore_ascii_case("admin") || user.permissions.iter().any(|p| p == "*") {
        return Ok(());
    }
    if let Some(binding) = db
        .get_rbac_binding_for(&user.email, gitlab_project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        if binding[perm.as_str()].as_bool().unwrap_or(false) {
            return Ok(());
        }
        return Err(format!(
            "RBAC 权限不足：用户 {} 在仓库 #{} 缺少 {} 权限（当前角色：{}）",
            user.email,
            gitlab_project_id,
            perm.as_str(),
            binding["role"].as_str().unwrap_or(&user.role)
        ));
    }
    let (r, m, ds, dp, rb, mp) = default_role_perms(&user.role);
    let allowed = match perm {
        RepoPerm::Review => r,
        RepoPerm::Merge => m,
        RepoPerm::DeployStaging => ds,
        RepoPerm::DeployProd => dp,
        RepoPerm::Rollback => rb,
        RepoPerm::ManagePolicy => mp,
    };
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "RBAC 权限不足：角色 `{}` 无权执行 `{}`（请联系管理员在 RBAC 面板授予仓库 #{} 权限）",
            user.role,
            perm.as_str(),
            gitlab_project_id
        ))
    }
}

// ------------------------------------------------------------------
// EnterpriseService (GitLab OAuth + RFC4511 LDAP + Feishu Notifier)
// ------------------------------------------------------------------

pub struct EnterpriseService {
    cfg: Config,
    db: Arc<Database>,
    http: Client,
}

impl EnterpriseService {
    pub fn new(cfg: Config, db: Arc<Database>) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("enterprise http client");
        Self { cfg, db, http }
    }

    // ---------- GitLab OAuth 2.0 ----------

    pub async fn get_gitlab_oauth_config(&self) -> GitLabOAuthConfig {
        if let Some(val) = self
            .db
            .get_setting_json("gitlab_oauth_cfg")
            .await
            .ok()
            .flatten()
        {
            if let Ok(mut parsed) = serde_json::from_value::<GitLabOAuthConfig>(val) {
                if parsed.client_id.is_empty() && !self.cfg.gitlab_oauth_client_id.is_empty() {
                    parsed.client_id = self.cfg.gitlab_oauth_client_id.clone();
                }
                if parsed.client_secret.is_empty()
                    && !self.cfg.gitlab_oauth_client_secret.is_empty()
                {
                    parsed.client_secret = self.cfg.gitlab_oauth_client_secret.clone();
                }
                return parsed;
            }
        }
        let has_env = !self.cfg.gitlab_oauth_client_id.is_empty()
            && !self.cfg.gitlab_oauth_client_secret.is_empty();
        GitLabOAuthConfig {
            enabled: has_env,
            client_id: self.cfg.gitlab_oauth_client_id.clone(),
            client_secret: self.cfg.gitlab_oauth_client_secret.clone(),
            redirect_uri: self.cfg.gitlab_oauth_redirect_uri.clone(),
            scopes: "read_user".to_string(),
            default_role: "developer".to_string(),
        }
    }

    pub async fn save_gitlab_oauth_config(
        &self,
        mut incoming: GitLabOAuthConfig,
    ) -> Result<GitLabOAuthConfig> {
        let current = self.get_gitlab_oauth_config().await;
        if incoming.client_secret.trim().is_empty() {
            incoming.client_secret = current.client_secret;
        }
        if incoming.redirect_uri.trim().is_empty() {
            incoming.redirect_uri = self.cfg.gitlab_oauth_redirect_uri.clone();
        }
        if incoming.scopes.trim().is_empty() {
            incoming.scopes = "read_user".to_string();
        }
        self.db
            .set_setting_json("gitlab_oauth_cfg", &serde_json::to_value(&incoming)?)
            .await?;
        Ok(incoming)
    }

    pub async fn start_gitlab_oauth(&self, override_redirect: Option<&str>) -> Result<Value> {
        let cfg = self.get_gitlab_oauth_config().await;
        if !cfg.enabled || cfg.client_id.is_empty() {
            return Err(anyhow!("GitLab OAuth 2.0 尚未启用或缺少 Client ID"));
        }
        let state = Uuid::new_v4().simple().to_string();
        let now = Utc::now().timestamp();
        self.db.remember_state("oauth", &state, now + 600).await?;
        let redirect = override_redirect
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.redirect_uri);
        let auth_url = format!(
            "{}/oauth/authorize?client_id={}&redirect_uri={}&response_type=code&scope={}&state={}",
            self.cfg.gitlab_public_url.trim_end_matches('/'),
            urlencoding::encode(&cfg.client_id),
            urlencoding::encode(redirect),
            urlencoding::encode(&cfg.scopes),
            urlencoding::encode(&state),
        );
        Ok(json!({
            "authorize_url": auth_url,
            "state": state,
            "redirect_uri": redirect
        }))
    }

    pub async fn complete_gitlab_oauth(
        &self,
        code: &str,
        state: &str,
        override_redirect: Option<&str>,
    ) -> Result<Principal> {
        let cfg = self.get_gitlab_oauth_config().await;
        if !cfg.enabled || cfg.client_id.is_empty() || cfg.client_secret.is_empty() {
            return Err(anyhow!("GitLab OAuth 2.0 未配置完整"));
        }
        if !self.db.consume_state("oauth", state).await? {
            return Err(anyhow!("OAuth state 无效或已过期，请重新点击 GitLab 登录"));
        }
        let redirect = override_redirect
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.redirect_uri);

        // 1. Exchange code for access_token against internal GitLab URL
        let token_url = format!("{}/oauth/token", self.cfg.gitlab_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&token_url)
            .form(&[
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("code", code),
                ("grant_type", "authorization_code"),
                ("redirect_uri", redirect),
            ])
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "GitLab OAuth token exchange HTTP {st}: {}",
                txt.chars().take(240).collect::<String>()
            ));
        }
        let tok_json: Value = serde_json::from_str(&txt)?;
        let gl_token = tok_json["access_token"]
            .as_str()
            .ok_or_else(|| anyhow!("GitLab OAuth response missing access_token"))?;

        // 2. Fetch authenticated GitLab user profile
        let user_url = format!("{}/api/v4/user", self.cfg.gitlab_url.trim_end_matches('/'));
        let uresp = self
            .http
            .get(&user_url)
            .bearer_auth(gl_token)
            .send()
            .await?;
        if !uresp.status().is_success() {
            return Err(anyhow!(
                "GitLab /api/v4/user failed: HTTP {}",
                uresp.status()
            ));
        }
        let gl_user: Value = uresp.json().await?;
        let email = gl_user["email"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| gl_user["username"].as_str())
            .ok_or_else(|| anyhow!("GitLab user has no email/username"))?
            .to_string();
        let name = gl_user["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&email)
            .to_string();
        let is_gl_admin = gl_user["is_admin"].as_bool().unwrap_or(false);

        // Preserve existing role if already provisioned, else admin for GitLab admin or configured default_role
        let role = if let Some((_, _, _, existing_role, _, _, is_active)) =
            self.db.get_enterprise_user(&email).await?
        {
            if !is_active {
                return Err(anyhow!("该用户已被管理员禁用"));
            }
            existing_role
        } else if is_gl_admin {
            "admin".to_string()
        } else {
            cfg.default_role.clone()
        };

        let saved = self
            .db
            .upsert_enterprise_user(&email, &name, &role, "gitlab_oauth", "", true)
            .await?;
        let perms = if role == "admin" {
            vec!["*".to_string()]
        } else {
            vec!["read".to_string(), "write".to_string()]
        };
        Ok(Principal {
            id: saved["id"].as_str().unwrap_or("usr_oauth").to_string(),
            email,
            name,
            role,
            tenant_id: "default".to_string(),
            permissions: perms,
        })
    }

    // ---------- Pure-Rust RFC 4511 LDAP v3 Simple Bind ----------

    pub async fn get_ldap_config(&self) -> LdapConfig {
        self.db
            .get_setting_json("ldap_cfg")
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub async fn save_ldap_config(&self, cfg: LdapConfig) -> Result<LdapConfig> {
        self.db
            .set_setting_json("ldap_cfg", &serde_json::to_value(&cfg)?)
            .await?;
        Ok(cfg)
    }

    pub async fn test_ldap_connection(&self, cfg: &LdapConfig) -> Result<Value> {
        if cfg.host.trim().is_empty() {
            return Err(anyhow!("LDAP host 不能为空"));
        }
        let addr = format!("{}:{}", cfg.host.trim(), cfg.port);
        let t0 = std::time::Instant::now();
        let stream = tokio::time::timeout(
            Duration::from_secs(cfg.timeout_secs.max(2)),
            TcpStream::connect(&addr),
        )
        .await
        .map_err(|_| anyhow!("LDAP TCP 连接超时: {addr}"))?
        .map_err(|e| anyhow!("LDAP TCP 连接失败 ({addr}): {e}"))?;
        drop(stream);
        Ok(json!({
            "ok": true,
            "address": addr,
            "latency_ms": t0.elapsed().as_millis() as i64,
            "protocol": "LDAPv3 (RFC 4511 BER Simple Bind)"
        }))
    }

    pub async fn authenticate_ldap(&self, username: &str, password: &str) -> Result<Principal> {
        let cfg = self.get_ldap_config().await;
        if !cfg.enabled || cfg.host.trim().is_empty() {
            return Err(anyhow!("LDAP 认证尚未启用"));
        }
        let uname = username.trim();
        if uname.is_empty() || password.is_empty() {
            return Err(anyhow!("LDAP 用户名和密码不能为空"));
        }
        // Prevent LDAP DN injection characters
        if uname.chars().any(|c| {
            matches!(
                c,
                ',' | '=' | '+' | '<' | '>' | '#' | ';' | '\\' | '"' | '\0'
            )
        }) {
            return Err(anyhow!("LDAP 用户名包含非法 DN 特殊字符"));
        }
        let bind_dn = cfg.bind_dn_template.replace("{username}", uname);
        ldap_v3_simple_bind(
            &cfg.host,
            cfg.port,
            &bind_dn,
            password,
            cfg.timeout_secs.max(3),
        )
        .await?;

        let email = uname.to_string();
        let role = if let Some((_, _, _, existing_role, _, _, is_active)) =
            self.db.get_enterprise_user(&email).await?
        {
            if !is_active {
                return Err(anyhow!("该 LDAP 用户已被管理员禁用"));
            }
            existing_role
        } else {
            cfg.default_role.clone()
        };
        let saved = self
            .db
            .upsert_enterprise_user(&email, uname, &role, "ldap", "", true)
            .await?;
        let perms = if role == "admin" {
            vec!["*".to_string()]
        } else {
            vec!["read".to_string(), "write".to_string()]
        };
        Ok(Principal {
            id: saved["id"].as_str().unwrap_or("usr_ldap").to_string(),
            email,
            name: uname.to_string(),
            role,
            tenant_id: "default".to_string(),
            permissions: perms,
        })
    }

    // ---------- Feishu (飞书) Bot Webhook v2 + HMAC-SHA256 Signing ----------

    pub async fn get_feishu_config(&self) -> FeishuConfig {
        self.db
            .get_setting_json("feishu_cfg")
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub async fn save_feishu_config(&self, mut incoming: FeishuConfig) -> Result<FeishuConfig> {
        let current = self.get_feishu_config().await;
        if incoming.signing_secret.trim().is_empty()
            && !incoming.webhook_url.is_empty()
            && incoming.webhook_url == current.webhook_url
        {
            incoming.signing_secret = current.signing_secret;
        }
        self.db
            .set_setting_json("feishu_cfg", &serde_json::to_value(&incoming)?)
            .await?;
        Ok(incoming)
    }

    pub async fn notify_feishu(
        &self,
        event_kind: &str,
        title: &str,
        template_color: &str,
        markdown_body: &str,
        action_path: &str,
    ) -> Result<Value> {
        let cfg = self.get_feishu_config().await;
        if !cfg.enabled || cfg.webhook_url.trim().is_empty() {
            return Ok(json!({"skipped": true, "reason": "feishu_disabled"}));
        }
        let allowed = match event_kind {
            "approval" => cfg.notify_approval,
            "review" => cfg.notify_review,
            "heal" => cfg.notify_heal,
            "rollback" => cfg.notify_rollback,
            "slo" => cfg.notify_slo,
            _ => true,
        };
        if !allowed {
            return Ok(json!({"skipped": true, "reason": "event_muted"}));
        }
        self.send_feishu_card(&cfg, title, template_color, markdown_body, action_path)
            .await
    }

    pub async fn send_feishu_card(
        &self,
        cfg: &FeishuConfig,
        title: &str,
        template_color: &str,
        markdown_body: &str,
        action_path: &str,
    ) -> Result<Value> {
        if cfg.webhook_url.trim().is_empty() {
            return Err(anyhow!("飞书 Webhook URL 不能为空"));
        }
        let ts = Utc::now().timestamp();
        let console_base = self
            .cfg
            .gitlab_oauth_redirect_uri
            .trim_end_matches("/login")
            .trim_end_matches('/');
        let action_url = format!("{console_base}{action_path}");

        let mut payload = json!({
            "msg_type": "interactive",
            "card": {
                "config": {"wide_screen_mode": true},
                "header": {
                    "template": template_color,
                    "title": {"tag": "plain_text", "content": format!("[Shipwright] {title}")}
                },
                "elements": [
                    {
                        "tag": "div",
                        "text": {"tag": "lark_md", "content": markdown_body}
                    },
                    {
                        "tag": "action",
                        "actions": [
                            {
                                "tag": "button",
                                "type": "primary",
                                "text": {"tag": "plain_text", "content": "打开 Shipwright 控制台处理"},
                                "url": action_url
                            }
                        ]
                    }
                ]
            }
        });

        if !cfg.signing_secret.trim().is_empty() {
            let sign = feishu_hmac_sign(ts, cfg.signing_secret.trim());
            payload["timestamp"] = Value::String(ts.to_string());
            payload["sign"] = Value::String(sign);
        }

        let resp = self
            .http
            .post(cfg.webhook_url.trim())
            .json(&payload)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!(
                "Feishu webhook HTTP {status}: {}",
                text.chars().take(240).collect::<String>()
            ));
        }
        let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
        if body["code"]
            .as_i64()
            .or_else(|| body["StatusCode"].as_i64())
            != Some(0)
        {
            return Err(anyhow!("Feishu API error: {}", body));
        }
        Ok(json!({"ok": true, "response": body}))
    }
}

/// Official Feishu Custom Bot Webhook v2 signature:
/// string_to_sign = "{timestamp}\n{secret}"
/// sign = base64(HMAC-SHA256(key = string_to_sign, msg = ""))
pub fn feishu_hmac_sign(timestamp: i64, secret: &str) -> String {
    let key = format!("{timestamp}\n{secret}");
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("hmac key");
    mac.update(b"");
    BASE64.encode(mac.finalize().into_bytes())
}

// ------------------------------------------------------------------
// RFC 4511 LDAP v3 BER Simple Bind Implementation (Zero native C deps)
// ------------------------------------------------------------------

fn ber_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len <= 0xff {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, (len & 0xff) as u8]
    }
}

fn ber_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&ber_len(val.len()));
    out.extend_from_slice(val);
    out
}

pub fn encode_ldap_simple_bind(msg_id: u8, bind_dn: &str, password: &str) -> Vec<u8> {
    let mut bind_body = Vec::new();
    bind_body.extend_from_slice(&ber_tlv(0x02, &[3u8])); // version = 3
    bind_body.extend_from_slice(&ber_tlv(0x04, bind_dn.as_bytes())); // name = bind_dn
    bind_body.extend_from_slice(&ber_tlv(0x80, password.as_bytes())); // simple auth [0]
    let bind_req = ber_tlv(0x60, &bind_body); // [APPLICATION 0] BindRequest

    let mut msg_body = Vec::new();
    msg_body.extend_from_slice(&ber_tlv(0x02, &[msg_id])); // messageID
    msg_body.extend_from_slice(&bind_req);
    ber_tlv(0x30, &msg_body) // SEQUENCE LDAPMessage
}

fn read_ber_len(buf: &[u8], pos: &mut usize) -> Result<usize> {
    if *pos >= buf.len() {
        return Err(anyhow!("truncated BER length"));
    }
    let first = buf[*pos];
    *pos += 1;
    if first < 0x80 {
        Ok(first as usize)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || *pos + count > buf.len() {
            return Err(anyhow!("invalid BER length"));
        }
        let mut len = 0usize;
        for _ in 0..count {
            len = (len << 8) | (buf[*pos] as usize);
            *pos += 1;
        }
        Ok(len)
    }
}

pub fn parse_ldap_bind_response(buf: &[u8]) -> Result<(u8, String)> {
    let mut pos = 0usize;
    if buf.get(pos) != Some(&0x30) {
        return Err(anyhow!("invalid LDAP response header"));
    }
    pos += 1;
    let _msg_len = read_ber_len(buf, &mut pos)?;
    // Skip messageID INTEGER (0x02)
    if buf.get(pos) != Some(&0x02) {
        return Err(anyhow!("missing LDAP messageID"));
    }
    pos += 1;
    let id_len = read_ber_len(buf, &mut pos)?;
    pos += id_len;
    // Expect BindResponse [APPLICATION 1] = 0x61
    if buf.get(pos) != Some(&0x61) {
        return Err(anyhow!(
            "unexpected LDAP operation tag (expected BindResponse 0x61)"
        ));
    }
    pos += 1;
    let _resp_len = read_ber_len(buf, &mut pos)?;
    // resultCode ENUMERATED (0x0A)
    if buf.get(pos) != Some(&0x0a) {
        return Err(anyhow!("missing LDAP resultCode"));
    }
    pos += 1;
    let rc_len = read_ber_len(buf, &mut pos)?;
    if rc_len == 0 || pos + rc_len > buf.len() {
        return Err(anyhow!("invalid LDAP resultCode"));
    }
    let result_code = buf[pos + rc_len - 1];
    pos += rc_len;

    // Optional matchedDN + diagnosticMessage OCTET STRINGs
    let mut diag = String::new();
    for idx in 0..2 {
        if buf.get(pos) == Some(&0x04) {
            pos += 1;
            if let Ok(slen) = read_ber_len(buf, &mut pos) {
                if pos + slen <= buf.len() {
                    if idx == 1 {
                        diag = String::from_utf8_lossy(&buf[pos..pos + slen]).to_string();
                    }
                    pos += slen;
                }
            }
        }
    }
    Ok((result_code, diag))
}

pub async fn ldap_v3_simple_bind(
    host: &str,
    port: u16,
    bind_dn: &str,
    password: &str,
    timeout_secs: u64,
) -> Result<()> {
    let addr = format!("{}:{port}", host.trim());
    let mut stream =
        tokio::time::timeout(Duration::from_secs(timeout_secs), TcpStream::connect(&addr))
            .await
            .map_err(|_| anyhow!("LDAP 连接超时: {addr}"))?
            .map_err(|e| anyhow!("无法连接 LDAP 服务器 {addr}: {e}"))?;

    let pkt = encode_ldap_simple_bind(1, bind_dn, password);
    tokio::time::timeout(Duration::from_secs(timeout_secs), stream.write_all(&pkt))
        .await
        .map_err(|_| anyhow!("LDAP Bind 发送超时"))??;

    let mut buf = vec![0u8; 1024];
    let n = tokio::time::timeout(Duration::from_secs(timeout_secs), stream.read(&mut buf))
        .await
        .map_err(|_| anyhow!("LDAP Bind 响应超时"))??;
    if n == 0 {
        return Err(anyhow!("LDAP 服务器关闭了连接"));
    }
    let (rc, diag) = parse_ldap_bind_response(&buf[..n])?;
    if rc == 0 {
        Ok(())
    } else if rc == 49 {
        Err(anyhow!("LDAP 认证失败：用户名或密码无效 (code 49)"))
    } else {
        Err(anyhow!("LDAP Bind 拒绝 (code {rc}): {diag}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn test_feishu_hmac_sign_deterministic() {
        let s1 = feishu_hmac_sign(1700000000, "test-secret");
        let s2 = feishu_hmac_sign(1700000000, "test-secret");
        let s3 = feishu_hmac_sign(1700000001, "test-secret");
        assert_eq!(s1, s2);
        assert_ne!(s1, s3);
        assert!(!s1.is_empty());
    }

    #[tokio::test]
    async fn test_ldap_v3_simple_bind_wire_protocol() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        // Spawn a real RFC 4511 LDAP responder accepting password "good-pass" and rejecting others with code 49
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req = vec![0u8; 512];
                let n = sock.read(&mut req).await.unwrap();
                let ok = req[..n].windows(9).any(|w| w == b"good-pass");
                let rc: u8 = if ok { 0 } else { 49 };
                let mut resp_body = Vec::new();
                resp_body.extend_from_slice(&ber_tlv(0x0a, &[rc]));
                resp_body.extend_from_slice(&ber_tlv(0x04, b""));
                resp_body.extend_from_slice(&ber_tlv(
                    0x04,
                    if ok { b"" } else { b"Invalid Credentials" },
                ));
                let bind_resp = ber_tlv(0x61, &resp_body);
                let mut msg = Vec::new();
                msg.extend_from_slice(&ber_tlv(0x02, &[1u8]));
                msg.extend_from_slice(&bind_resp);
                let frame = ber_tlv(0x30, &msg);
                sock.write_all(&frame).await.unwrap();
            }
        });

        assert!(
            ldap_v3_simple_bind("127.0.0.1", port, "uid=alice,dc=test", "good-pass", 3)
                .await
                .is_ok()
        );
        assert!(
            ldap_v3_simple_bind("127.0.0.1", port, "uid=alice,dc=test", "bad-pass", 3)
                .await
                .is_err()
        );
        server.await.unwrap();
    }

    #[cfg(feature = "integration")]
    #[sqlx::test]
    async fn test_rbac_role_and_per_repo_override(pool: sqlx::PgPool) {
        let db = Database { pool };
        let dev = Principal {
            id: "u1".into(),
            email: "dev@corp.io".into(),
            name: "Dev".into(),
            role: "developer".into(),
            tenant_id: "default".into(),
            permissions: vec!["read".into()],
        };
        // Default developer cannot merge or deploy prod
        assert!(check_repo_permission(&db, &dev, 3, RepoPerm::Review)
            .await
            .is_ok());
        assert!(check_repo_permission(&db, &dev, 3, RepoPerm::Merge)
            .await
            .is_err());
        assert!(check_repo_permission(&db, &dev, 3, RepoPerm::DeployProd)
            .await
            .is_err());

        // Grant repo #3 release_manager binding
        db.upsert_rbac_binding(
            "dev@corp.io",
            3,
            "release_manager",
            true,
            true,
            true,
            true,
            true,
            false,
        )
        .await
        .unwrap();
        assert!(check_repo_permission(&db, &dev, 3, RepoPerm::Merge)
            .await
            .is_ok());
        assert!(check_repo_permission(&db, &dev, 3, RepoPerm::DeployProd)
            .await
            .is_ok());
        // Repo #99 still denied!
        assert!(check_repo_permission(&db, &dev, 99, RepoPerm::DeployProd)
            .await
            .is_err());
    }
}
