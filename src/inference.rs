//! Model selection is shared via PostgreSQL. Endpoints and credentials stay in the deployment.
//! Each job resolves one immutable set before doing any work.
use std::{collections::BTreeMap, env};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    config::Config,
    db::Database,
    language::Language,
    models::{new_id, now_iso},
};

const KEY: &str = "inference.v1";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Review,
    Coding,
    Decision,
    Embedding,
    Rerank,
}

impl Role {
    pub const ALL: [Self; 5] = [
        Self::Review,
        Self::Coding,
        Self::Decision,
        Self::Embedding,
        Self::Rerank,
    ];

    fn kind(self) -> Kind {
        match self {
            Self::Review | Self::Coding => Kind::Openai,
            Self::Decision => Kind::Decision,
            Self::Embedding => Kind::Embedding,
            Self::Rerank => Kind::Rerank,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[serde(alias = "llm", alias = "claude")]
    Openai,
    Decision,
    Embedding,
    Rerank,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub protocol: String,
}

pub type Choices = BTreeMap<Role, Choice>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderSpec {
    id: String,
    label: String,
    kind: Kind,
    url: String,
}

struct Provider {
    label: String,
    kind: Kind,
    url: String,
    key: String,
}

pub struct Catalog {
    providers: BTreeMap<String, Provider>,
    defaults: Choices,
}

#[derive(Clone)]
pub struct Target {
    pub choice: Choice,
    pub url: String,
    pub key: String,
}

#[derive(Clone)]
pub struct Resolved {
    pub review: Target,
    pub coding: Target,
    pub decision: Target,
    pub embedding: Target,
    pub rerank: Target,
    pub space: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stored {
    pub revision: i64,
    pub overrides: Choices,
    pub automatic_language: Language,
    pub repo_languages: BTreeMap<i64, Language>,
    pub updated_at: Option<String>,
    pub updated_by: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub revision: i64,
    pub automatic_language: Option<Language>,
    pub repo_languages: Option<BTreeMap<i64, Language>>,
    pub overrides: Choices,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub role: Role,
    pub choice: Choice,
}

pub enum SaveError {
    Conflict,
    Invalid(String),
    Database(anyhow::Error),
}
impl From<anyhow::Error> for SaveError {
    fn from(e: anyhow::Error) -> Self {
        Self::Database(e)
    }
}
impl From<sqlx::Error> for SaveError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e.into())
    }
}

impl Catalog {
    pub fn base(cfg: &Config) -> Self {
        let mut providers = BTreeMap::new();
        let mut defaults = Choices::new();
        let decision_model = env::var("SHIPWRIGHT_DECISION_MODEL").unwrap_or_default();
        for (role, id, url, key, model) in [
            (
                Role::Review,
                "review",
                &cfg.qwen_base_url,
                &cfg.qwen_api_key,
                cfg.qwen_model.as_str(),
            ),
            (
                Role::Coding,
                "coding",
                &cfg.muse_base_url,
                &cfg.muse_api_key,
                cfg.muse_model.as_str(),
            ),
            (
                Role::Decision,
                "decision",
                &cfg.decision_url,
                &cfg.decision_api_key,
                decision_model.as_str(),
            ),
            (
                Role::Embedding,
                "embedding",
                &cfg.embed_url,
                &cfg.muse_api_key,
                cfg.embed_model.as_str(),
            ),
            (
                Role::Rerank,
                "rerank",
                &cfg.rerank_url,
                &cfg.muse_api_key,
                cfg.rerank_model.as_str(),
            ),
        ] {
            providers.insert(
                id.into(),
                Provider {
                    label: id.into(),
                    kind: role.kind(),
                    url: url.clone(),
                    key: key.clone(),
                },
            );
            defaults.insert(
                role,
                Choice {
                    provider: id.into(),
                    model: model.into(),
                    effort: match role {
                        Role::Review => env::var("SHIPWRIGHT_REVIEW_EFFORT").unwrap_or_default(),
                        Role::Coding => env::var("SHIPWRIGHT_CODING_EFFORT").unwrap_or_default(),
                        _ => String::new(),
                    },
                    protocol: match role {
                        Role::Review => "auto",
                        Role::Coding => "auto",
                        _ => "",
                    }
                    .into(),
                },
            );
        }
        Self {
            providers,
            defaults,
        }
    }

    pub fn deployed(cfg: &Config) -> Result<Self> {
        let mut set = Self::base(cfg);
        let raw = env::var("SHIPWRIGHT_MODEL_PROVIDERS_JSON").unwrap_or_default();
        if !raw.trim().is_empty() {
            let specs: Vec<ProviderSpec> =
                serde_json::from_str(&raw).context("invalid SHIPWRIGHT_MODEL_PROVIDERS_JSON")?;
            for spec in specs {
                ensure!(
                    !spec.id.is_empty()
                        && spec.id.len() <= 48
                        && spec
                            .id
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                        && !set.providers.contains_key(&spec.id),
                    "duplicate or invalid inference provider id"
                );
                ensure!(
                    !spec.label.trim().is_empty() && spec.label.len() <= 128,
                    "invalid provider label"
                );
                let url = url::Url::parse(&spec.url).context("invalid provider URL")?;
                ensure!(
                    matches!(url.scheme(), "http" | "https")
                        && url.has_host()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none(),
                    "use a provider URL without credentials or query"
                );
                let key = env::var(format!(
                    "SHIPWRIGHT_MODEL_KEY_{}",
                    spec.id.to_ascii_uppercase()
                ))
                .unwrap_or_default();
                set.providers.insert(
                    spec.id,
                    Provider {
                        label: spec.label,
                        kind: spec.kind,
                        url: spec.url,
                        key,
                    },
                );
            }
        }
        Ok(set)
    }

    fn validate(&self, role: Role, choice: &Choice) -> Result<()> {
        let p = self
            .providers
            .get(&choice.provider)
            .context(crate::language::t(
                "服务未配置，请刷新设置",
                "Service unavailable. Refresh settings.",
            ))?;
        ensure!(
            p.kind == role.kind(),
            crate::language::t(
                "服务与任务类型不匹配",
                "This service does not support the task."
            )
        );
        ensure!(
            !p.key.trim().is_empty() && !p.url.trim().is_empty(),
            crate::language::t(
                "服务地址或凭据未配置",
                "Service URL or credentials are missing."
            )
        );
        ensure!(
            choice.model.len() <= 256
                && (role == Role::Decision || !choice.model.is_empty())
                && choice.model.chars().all(|c| !c.is_control()
                    && !c.is_whitespace()
                    && !matches!(c, '<' | '>' | '`' | '\\' | '"' | '\'')),
            crate::language::t(
                "请输入有效的模型 ID，不能包含空格或控制字符",
                "Enter a valid model ID without whitespace or control characters."
            )
        );
        ensure!(
            match role {
                Role::Review | Role::Coding =>
                    crate::protocol::Protocol::candidates(&choice.protocol).is_ok(),
                _ => choice.protocol.is_empty(),
            },
            crate::language::t("当前任务不支持所选协议", "Invalid protocol for this task.")
        );
        ensure!(
            choice.effort.is_empty()
                || (p.kind == Kind::Openai
                    && matches!(choice.protocol.as_str(), "auto" | "responses")
                    && matches!(
                        choice.effort.as_str(),
                        "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
                    )),
            crate::language::t(
                "当前协议不支持该推理强度",
                "Invalid reasoning effort for this protocol."
            )
        );
        Ok(())
    }

    pub fn resolve(&self, overrides: &Choices) -> Result<Resolved> {
        for (&role, choice) in overrides {
            self.validate(role, choice)?;
        }
        let target = |role| {
            let choice = overrides
                .get(&role)
                .unwrap_or(&self.defaults[&role])
                .clone();
            let p = &self.providers[&choice.provider];
            Target {
                choice,
                url: p.url.clone(),
                key: p.key.clone(),
            }
        };
        let embedding = target(Role::Embedding);
        // Preserve the existing v4 collections. Different embeddings must never share a search space,
        // even when their vector dimensions happen to match.
        let original = env::var("SHIPWRIGHT_LEGACY_EMBED_MODEL")
            .unwrap_or_else(|_| self.defaults[&Role::Embedding].model.clone());
        let space =
            if embedding.choice.provider == "embedding" && embedding.choice.model == original {
                String::new()
            } else {
                let identity = format!(
                    "{}\0{}\0{}",
                    embedding.choice.provider, embedding.url, embedding.choice.model
                );
                hex::encode(&Sha256::digest(identity.as_bytes())[..12])
            };
        Ok(Resolved {
            review: target(Role::Review),
            coding: target(Role::Coding),
            decision: target(Role::Decision),
            embedding,
            rerank: target(Role::Rerank),
            space,
        })
    }

    pub fn describe(&self, stored: &Stored, admin: bool) -> Value {
        let mut active = self.defaults.clone();
        active.extend(stored.overrides.clone());
        let mut value = json!({"revision":stored.revision,"active":active,"editable":admin,"automatic_language":stored.automatic_language,"updated_at":stored.updated_at});
        if admin {
            value["repo_languages"] = json!(stored.repo_languages);
            value["updated_by"] = json!(stored.updated_by);
            value["defaults"] = json!(self.defaults);
            value["overrides"] = json!(stored.overrides);
            value["providers"]=Value::Array(self.providers.iter().map(|(id,p)|{
                // No bearer tokens, query strings or userinfo are part of the browser contract.
                let endpoint=url::Url::parse(&p.url).ok().map(|u|format!("{}{}",u.origin().ascii_serialization(),u.path()));
                json!({"id":id,"label":p.label,"endpoint":endpoint,"configured":!p.key.trim().is_empty()&&!p.url.trim().is_empty(),
                        "catalog":p.kind==Kind::Openai,"roles":Role::ALL.into_iter().filter(|r|r.kind()==p.kind).collect::<Vec<_>>()})
            }).collect());
        }
        value
    }

    pub async fn models(&self, id: &str, protocol: &str) -> Result<Vec<String>> {
        let p = self.providers.get(id).context("provider not configured")?;
        ensure!(
            p.kind == Kind::Openai && !p.key.is_empty(),
            "model discovery unavailable"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(7))
            .build()?;
        let data = crate::protocol::discover(&client, &p.url, &p.key, protocol).await?;
        let mut ids: Vec<_> = data["data"]
            .as_array()
            .context("expected model list")?
            .iter()
            .filter_map(|v| v["id"].as_str())
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .take(1000)
            .map(str::to_owned)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    pub async fn save(
        &self,
        db: &Database,
        actor: &str,
        change: Change,
    ) -> Result<Stored, SaveError> {
        self.resolve(&change.overrides)
            .map_err(|e| SaveError::Invalid(e.to_string()))?;
        let mut tx = db.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,10))")
            .bind(KEY)
            .execute(&mut *tx)
            .await?;
        let old = sqlx::query_scalar::<_, sqlx::types::Json<Stored>>(
            "SELECT value_json FROM policy_settings WHERE key=$1 FOR UPDATE",
        )
        .bind(KEY)
        .fetch_optional(&mut *tx)
        .await?
        .map(|v| v.0)
        .unwrap_or_default();
        if old.revision != change.revision {
            return Err(SaveError::Conflict);
        }
        let automatic_language = change.automatic_language.unwrap_or(old.automatic_language);
        let repo_languages = change
            .repo_languages
            .unwrap_or_else(|| old.repo_languages.clone());
        let languages_changed =
            automatic_language != old.automatic_language || repo_languages != old.repo_languages;
        if change.overrides == old.overrides && !languages_changed {
            return Ok(old);
        }
        let changed_ids: Vec<i64> = repo_languages
            .iter()
            .filter(|(id, lang)| old.repo_languages.get(id) != Some(lang))
            .map(|(&id, _)| id)
            .collect();
        if !changed_ids.is_empty() {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM repositories WHERE gitlab_project_id = ANY($1)",
            )
            .bind(&changed_ids)
            .fetch_one(&mut *tx)
            .await?;
            if count != changed_ids.len() as i64 {
                return Err(SaveError::Invalid("Unknown repository".into()));
            }
        }
        let updated = now_iso();
        let stored = Stored {
            revision: old.revision + 1,
            overrides: change.overrides,
            automatic_language,
            repo_languages,
            updated_at: Some(updated.clone()),
            updated_by: Some(actor.into()),
        };
        let changes = Role::ALL
            .into_iter()
            .filter(|r| old.overrides.get(r) != stored.overrides.get(r))
            .collect::<Vec<_>>();
        sqlx::query("INSERT INTO policy_settings(key,value_json,updated_at) VALUES($1,$2,$3)
           ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,updated_at=excluded.updated_at")
           .bind(KEY).bind(sqlx::types::Json(&stored)).bind(&updated).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO audit_logs VALUES($1,$2,'models.updated',$3,$4,$5)")
            .bind(new_id("aud"))
            .bind(actor)
            .bind(KEY)
            .bind(json!({"revision":stored.revision,"roles":changes,"languages_changed":languages_changed}))
            .bind(&updated)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(stored)
    }
}

impl Stored {
    pub fn for_repo(&self, pid: i64) -> Language {
        self.repo_languages
            .get(&pid)
            .copied()
            .unwrap_or(self.automatic_language)
    }
    pub async fn read(db: &Database) -> Result<Self> {
        match db.get_setting_json(KEY).await? {
            None => Ok(Self::default()),
            Some(v) => serde_json::from_value(v).context("invalid stored model settings"),
        }
    }
}
