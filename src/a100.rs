use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::inference::{Catalog, Resolved, Role};
use crate::protocol::{discover, Conversation, Turn};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ResponseToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone)]
pub struct A100Gateway {
    profiles: Arc<Resolved>,
    cfg: Config,
    http: Client,
    decision_sem: Arc<Semaphore>,
    pub(crate) index_cache: Arc<std::sync::Mutex<crate::memory::IndexCache>>,
    think_re: Regex,
    fence_start: Regex,
    fence_end: Regex,
}

impl A100Gateway {
    pub fn new(cfg: Config) -> Self {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(240))
            .connect_timeout(Duration::from_secs(8))
            .build()
            .expect("reqwest client");
        Self {
            profiles: Arc::new(
                Catalog::base(&cfg)
                    .resolve(&Default::default())
                    .expect("built-in model routes"),
            ),
            cfg,
            http,
            decision_sem: Arc::new(Semaphore::new(1)),
            index_cache: Default::default(),
            think_re: Regex::new(r"(?is)<think>.*?</think>").unwrap(),
            fence_start: Regex::new(r"(?i)^```(?:json)?\s*").unwrap(),
            fence_end: Regex::new(r"\s*```$").unwrap(),
        }
    }

    pub fn configured(&self, profiles: Resolved) -> Self {
        Self {
            profiles: Arc::new(profiles),
            ..self.clone()
        }
    }

    pub fn decision_model(&self) -> &str {
        let model = &self.profiles.decision.choice.model;
        if model.is_empty() {
            "service-default"
        } else {
            model
        }
    }

    pub fn embedding_space(&self) -> &str {
        &self.profiles.space
    }
    pub fn coding_effort(&self) -> &str {
        &self.profiles.coding.choice.effort
    }

    pub fn coding_model(&self) -> &str {
        &self.profiles.coding.choice.model
    }

    pub fn review_model(&self) -> &str {
        &self.profiles.review.choice.model
    }

    pub fn collection_name(&self, suffix: &str) -> String {
        self.collection_in(self.embedding_space(), suffix)
    }
    pub fn collection_in(&self, space: &str, suffix: &str) -> String {
        let prefix = self.cfg.qdrant_prefix.trim_matches('_');
        if space.is_empty() {
            format!("{prefix}_{suffix}")
        } else {
            format!("{prefix}_{space}_{suffix}")
        }
    }

    fn strip_think(&self, s: &str) -> String {
        self.think_re.replace_all(s, "").trim().to_string()
    }

    fn parse_json_obj(&self, content: &str) -> Result<Value> {
        let cleaned = self.strip_think(content);
        let stripped = self.fence_start.replace(&cleaned, "");
        let stripped = self.fence_end.replace(&stripped, "");
        if let Ok(val) = serde_json::from_str::<Value>(&stripped) {
            if val.is_object() {
                return Ok(val);
            }
        }
        if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}')) {
            if end > start {
                let slice = &stripped[start..=end];
                let val: Value = serde_json::from_str(slice)?;
                if val.is_object() {
                    return Ok(val);
                }
            }
        }
        Err(anyhow!(
            "Model did not return valid JSON object: {}",
            cleaned.chars().take(220).collect::<String>()
        ))
    }

    pub fn extract_response_text(&self, resp: &Value) -> String {
        let mut parts = Vec::new();
        if let Some(arr) = resp["output"].as_array() {
            for item in arr {
                if item["type"].as_str() == Some("message") {
                    if let Some(content) = item["content"].as_array() {
                        for chunk in content {
                            if matches!(chunk["type"].as_str(), Some("output_text") | Some("text"))
                            {
                                if let Some(t) = chunk["text"].as_str() {
                                    parts.push(t);
                                }
                            }
                        }
                    }
                }
            }
        }
        if parts.is_empty() {
            if let Some(t) = resp["output_text"].as_str() {
                parts.push(t);
            }
        }
        self.strip_think(&parts.join("\n"))
    }

    pub fn extract_function_calls(resp: &Value) -> Vec<ResponseToolCall> {
        let mut calls = Vec::new();
        if let Some(arr) = resp["output"].as_array() {
            for item in arr {
                if item["type"].as_str() == Some("function_call") {
                    let call_id = item["call_id"]
                        .as_str()
                        .or_else(|| item["id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = item["name"].as_str().unwrap_or("").to_string();
                    let arguments = match &item["arguments"] {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    if !call_id.is_empty() && !name.is_empty() {
                        calls.push(ResponseToolCall {
                            call_id,
                            name,
                            arguments,
                        });
                    }
                }
            }
        }
        calls
    }

    pub async fn coding_turn(
        &self,
        session: &mut Conversation,
        instructions: &str,
        input: Value,
        tools: &Value,
    ) -> Result<Value> {
        session
            .send(
                &self.http,
                &self.profiles.coding,
                Turn {
                    instructions,
                    input,
                    tools: Some(tools),
                    store: true,
                    tokens: 12288,
                },
            )
            .await
    }
    pub async fn review_json(&self, system: &str, prompt: &str, max_tokens: u32) -> Result<Value> {
        let instructions = format!("{system}\n\n{}", crate::language::instruction());
        let mut session = Conversation::default();
        let response = session
            .send(
                &self.http,
                &self.profiles.review,
                Turn {
                    instructions: &instructions,
                    input: json!(prompt),
                    tools: None,
                    tokens: max_tokens,
                    store: false,
                },
            )
            .await?;
        let mut parsed = self.parse_json_obj(&self.extract_response_text(&response))?;
        parsed["model_used"] = json!(session
            .standby
            .as_ref()
            .map_or(self.review_model(), |t| t.choice.model.as_str()));
        parsed["protocol"] = json!(session.protocol().map(|p| p.id()));
        Ok(parsed)
    }

    // The deployed /decide service normally selects its own model.
    pub async fn decide(&self, state: &str, questions: Value) -> Result<Value> {
        let begin = Instant::now();
        crate::activity::event("model", "Decision").await;
        let mut requests = 0;
        let result = self.decide_native(state, questions, &mut requests).await;
        crate::activity::record_requests(
            &self.profiles.decision,
            Role::Decision,
            "decide",
            begin,
            result.is_ok(),
            &Value::Null,
            requests,
        )
        .await;
        result
    }
    async fn decide_native(
        &self,
        state: &str,
        questions: Value,
        requests: &mut i32,
    ) -> Result<Value> {
        if self.profiles.decision.url.is_empty() || self.profiles.decision.key.is_empty() {
            return Err(anyhow!("Decision endpoint not configured"));
        }
        // Serialize concurrent calls locally to match A100 single-slot Decision GPU mutex
        let _permit = self
            .decision_sem
            .acquire()
            .await
            .map_err(|e| anyhow!("decision semaphore closed: {e}"))?;
        let bounded: String = state.chars().take(14000).collect();
        let mut body = json!({
            "state": bounded,
            "questions": questions,
            "layout": "state_sees_own_question"
        });
        if !self.profiles.decision.choice.model.is_empty() {
            body["model"] = json!(self.profiles.decision.choice.model);
        }
        let mut last_err = String::new();
        for attempt in 1..=6u64 {
            *requests += 1;
            let resp = self
                .http
                .post(&self.profiles.decision.url)
                .timeout(Duration::from_secs(12))
                .bearer_auth(&self.profiles.decision.key)
                .json(&body)
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            if status.as_u16() == 429 && attempt < 6 {
                tokio::time::sleep(Duration::from_millis(400 * attempt)).await;
                last_err = text;
                continue;
            }
            if !status.is_success() {
                return Err(anyhow!(
                    "Decision HTTP {status}: {}",
                    text.chars().take(300).collect::<String>()
                ));
            }
            let data: Value = serde_json::from_str(&text)?;
            if !data.get("answers").map(|v| v.is_object()).unwrap_or(false) {
                return Err(anyhow!("Decision API missing answers object"));
            }
            return Ok(data);
        }
        Err(anyhow!("Decision HTTP 429 after retries: {last_err}"))
    }

    // ------------------------------------------------------------------
    // Embeddings
    // ------------------------------------------------------------------

    pub async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let begin = Instant::now();
        crate::activity::event("model", "Embedding").await;
        let mut requests = 0;
        let result = self.embed_native(texts, &mut requests).await;
        crate::activity::record_requests(
            &self.profiles.embedding,
            Role::Embedding,
            "embed",
            begin,
            result.is_ok(),
            &Value::Null,
            requests,
        )
        .await;
        result
    }
    async fn embed_native(&self, texts: &[String], requests: &mut i32) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let mut all = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(16) {
            *requests += 1;
            let inputs: Vec<String> = chunk
                .iter()
                .map(|s| s.chars().take(6000).collect())
                .collect();
            let resp = self
                .http
                .post(&self.profiles.embedding.url)
                .timeout(Duration::from_secs(30))
                .bearer_auth(&self.profiles.embedding.key)
                .json(&json!({
                    "model": self.profiles.embedding.choice.model,
                    "input": inputs
                }))
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                return Err(anyhow!(
                    "Embed HTTP {status}: {}",
                    text.chars().take(300).collect::<String>()
                ));
            }
            let payload: Value = serde_json::from_str(&text)?;
            let mut items = payload["data"].as_array().cloned().unwrap_or_default();
            items.sort_by_key(|v| v["index"].as_u64().unwrap_or(0));
            anyhow::ensure!(items.len() == chunk.len(), "embedding batch incomplete");
            for (ix, item) in items.into_iter().enumerate() {
                anyhow::ensure!(
                    item["index"].as_u64().is_none_or(|v| v == ix as u64),
                    "unexpected embedding index"
                );
                let vec: Vec<f32> = item["embedding"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_f64().map(|f| f as f32))
                            .collect()
                    })
                    .unwrap_or_default();
                anyhow::ensure!(
                    !vec.is_empty() && vec.iter().all(|v| v.is_finite()),
                    "invalid embedding"
                );
                all.push(vec);
            }
        }
        Ok(all)
    }

    // ------------------------------------------------------------------
    // Reranking
    // ------------------------------------------------------------------

    pub async fn rerank(
        &self,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<Vec<(usize, f64)>> {
        if documents.is_empty() {
            return Ok(vec![]);
        }
        let begin = Instant::now();
        crate::activity::event("model", "Rerank").await;
        let result = self.rerank_native(query, documents, top_n).await;
        crate::activity::record(
            &self.profiles.rerank,
            Role::Rerank,
            "rerank",
            begin,
            result.is_ok(),
            &Value::Null,
        )
        .await;
        result
    }
    async fn rerank_native(
        &self,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<Vec<(usize, f64)>> {
        if documents.is_empty() {
            return Ok(vec![]);
        }
        let docs: Vec<String> = documents
            .iter()
            .map(|d| d.chars().take(4000).collect())
            .collect();
        let resp = self
            .http
            .post(&self.profiles.rerank.url)
            .timeout(Duration::from_secs(30))
            .bearer_auth(&self.profiles.rerank.key)
            .json(&json!({
                "model": self.profiles.rerank.choice.model,
                "query": query.chars().take(3000).collect::<String>(),
                "documents": docs,
                "top_n": top_n
            }))
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!(
                "Rerank HTTP {status}: {}",
                text.chars().take(300).collect::<String>()
            ));
        }
        let payload: Value = serde_json::from_str(&text)?;
        let out = payload["results"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let idx = item["index"].as_u64()? as usize;
                        let score = item["relevance_score"].as_f64().unwrap_or(0.0);
                        Some((idx, score))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Qdrant v1.20.4 (:8000/qdrant/collections/byrag_*)
    // ------------------------------------------------------------------

    pub async fn qdrant_ensure_collection(&self, collection: &str, dim: usize) -> Result<()> {
        let base = self.cfg.qdrant_url.trim_end_matches('/');
        let url = format!("{base}/collections/{collection}");
        let check = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(10))
            .bearer_auth(&self.cfg.muse_api_key)
            .send()
            .await?;
        if check.status().is_success() {
            let data: Value = check.json().await?;
            if let Some(size) = data["result"]["config"]["params"]["vectors"]["size"].as_u64() {
                anyhow::ensure!(
                    size as usize == dim,
                    "embedding dimension mismatch for {collection}"
                );
            }
            return Ok(());
        }
        anyhow::ensure!(
            check.status().as_u16() == 404,
            "could not inspect vector collection {collection}"
        );
        let create = self
            .http
            .put(&url)
            .timeout(Duration::from_secs(15))
            .bearer_auth(&self.cfg.muse_api_key)
            .json(&json!({"vectors": {"size": dim, "distance": "Cosine"}}))
            .send()
            .await?;
        if !create.status().is_success() {
            let status = create.status();
            let txt = create.text().await.unwrap_or_default();
            return Err(anyhow!("Qdrant create {collection} HTTP {status}: {txt}"));
        }
        Ok(())
    }

    pub async fn qdrant_upsert(&self, collection: &str, points: &[Value]) -> Result<usize> {
        if points.is_empty() {
            return Ok(0);
        }
        let dim = points[0]["vector"].as_array().map_or(0, Vec::len);
        anyhow::ensure!(
            dim > 0
                && points
                    .iter()
                    .all(|item| item["vector"].as_array().is_some_and(|v| v.len() == dim)),
            "inconsistent embedding dimensions"
        );
        self.qdrant_ensure_collection(collection, dim).await?;
        let base = self.cfg.qdrant_url.trim_end_matches('/');
        let url = format!("{base}/collections/{collection}/points?wait=true");
        for chunk in points.chunks(32) {
            let resp = self
                .http
                .put(&url)
                .timeout(Duration::from_secs(30))
                .bearer_auth(&self.cfg.muse_api_key)
                .json(&json!({"points": chunk}))
                .send()
                .await?;
            if !resp.status().is_success() {
                let st = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                return Err(anyhow!("Qdrant upsert {collection} HTTP {st}: {txt}"));
            }
            let confirmation: Value = resp.json().await?;
            anyhow::ensure!(
                confirmation["result"]["status"] == "completed",
                "Qdrant did not confirm upsert"
            );
        }
        Ok(points.len())
    }

    pub async fn delete_code_version(
        &self,
        collection: &str,
        project: i64,
        version: &str,
    ) -> Result<()> {
        let url = format!(
            "{}/collections/{collection}/points/delete?wait=true",
            self.cfg.qdrant_url.trim_end_matches('/')
        );
        let predicate = if version == "legacy" {
            json!({"is_empty":{"key":"version"}})
        } else {
            json!({"key":"version","match":{"value":version}})
        };
        let result:Value=self.http.post(url).timeout(Duration::from_secs(15)).bearer_auth(&self.cfg.muse_api_key)
            .json(&json!({"filter":{"must":[{"key":"gitlab_project_id","match":{"value":project}},predicate]}}))
            .send().await?.error_for_status()?.json().await?;
        anyhow::ensure!(
            result["result"]["status"] == "completed",
            "Qdrant did not confirm cleanup"
        );
        Ok(())
    }

    // This is an independent lexical candidate set. It uses the same collection and
    // active-version filter as dense search, including older unversioned code.
    pub async fn code_matches(
        &self,
        collection: &str,
        scope: Value,
        terms: &[String],
        limit: usize,
    ) -> Result<Vec<Value>> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let base = self.cfg.qdrant_url.trim_end_matches('/');
        let mut alternatives = Vec::new();
        for term in terms {
            alternatives.push(json!({"key":"text","match":{"text":term}}));
            if term.to_lowercase() != *term {
                alternatives.push(json!({"key":"text","match":{"text":term.to_lowercase()}}));
            }
        }
        let response=self.http.post(format!("{base}/collections/{collection}/points/scroll"))
            .timeout(Duration::from_millis(1800))
            .bearer_auth(&self.cfg.muse_api_key)
            .json(&json!({"filter":{"must":[scope,{"should":alternatives}]},"with_payload":true,"with_vector":false,"limit":limit}))
            .send().await?;
        if response.status().as_u16() == 404 {
            return Ok(Vec::new());
        }
        let body: Value = response.error_for_status()?.json().await?;
        body["result"]["points"]
            .as_array()
            .cloned()
            .ok_or_else(|| anyhow!("no lexical results field"))
    }

    pub async fn qdrant_search(
        &self,
        collection: &str,
        vector: Vec<f32>,
        limit: usize,
        filter: Option<Value>,
    ) -> Result<Vec<Value>> {
        let base = self.cfg.qdrant_url.trim_end_matches('/');
        let url = format!("{base}/collections/{collection}/points/search");
        let mut body = json!({
            "vector": vector,
            "limit": limit,
            "with_payload": true
        });
        if let Some(filter) = filter {
            body["filter"] = filter;
        }
        let resp = self
            .http
            .post(&url)
            .timeout(Duration::from_secs(15))
            .bearer_auth(&self.cfg.muse_api_key)
            .json(&body)
            .send()
            .await?;
        if resp.status().as_u16() == 404 {
            return Ok(vec![]);
        }
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!("Qdrant search {collection} HTTP {st}: {txt}"));
        }
        let payload: Value = serde_json::from_str(&txt)?;
        Ok(payload["result"].as_array().cloned().unwrap_or_default())
    }

    pub async fn qdrant_collection_info(&self, collection: &str) -> Value {
        let base = self.cfg.qdrant_url.trim_end_matches('/');
        let url = format!("{base}/collections/{collection}");
        match self
            .http
            .get(&url)
            .timeout(Duration::from_secs(8))
            .bearer_auth(&self.cfg.muse_api_key)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(v) = resp.json::<Value>().await {
                    let res = &v["result"];
                    return json!({
                        "name": collection,
                        "exists": true,
                        "status": res["status"].as_str().unwrap_or("green"),
                        "points_count": res["points_count"].as_u64().unwrap_or(0),
                        "indexed_vectors_count": res["indexed_vectors_count"].as_u64().unwrap_or(0),
                    });
                }
                json!({"name": collection, "exists": false, "points_count": 0})
            }
            _ => json!({"name": collection, "exists": false, "points_count": 0}),
        }
    }

    // ------------------------------------------------------------------
    // Neo4j 5 Knowledge Graph (:8000/neo4j/db/neo4j/tx/commit)
    // ------------------------------------------------------------------

    pub async fn neo4j_batch(&self, statements: Vec<(&str, Value)>) -> Result<Vec<Vec<Value>>> {
        let stmts: Vec<Value> = statements
            .into_iter()
            .map(|(s, p)| json!({"statement": s, "parameters": p}))
            .collect();
        let resp = self
            .http
            .post(&self.cfg.neo4j_url)
            .timeout(Duration::from_secs(20))
            .bearer_auth(&self.cfg.muse_api_key)
            .json(&json!({"statements": stmts}))
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "Neo4j HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        let payload: Value = serde_json::from_str(&txt)?;
        if let Some(errs) = payload["errors"].as_array() {
            if !errs.is_empty() {
                return Err(anyhow!("Neo4j Cypher error: {}", errs[0]));
            }
        }
        let mut results = Vec::new();
        for res in payload["results"].as_array().cloned().unwrap_or_default() {
            let cols: Vec<String> = res["columns"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let mut rows = Vec::new();
            for item in res["data"].as_array().cloned().unwrap_or_default() {
                let mut map = serde_json::Map::new();
                if let Some(vals) = item["row"].as_array() {
                    for (c, v) in cols.iter().zip(vals.iter()) {
                        map.insert(c.clone(), v.clone());
                    }
                }
                rows.push(Value::Object(map));
            }
            results.push(rows);
        }
        Ok(results)
    }

    pub async fn neo4j_cypher(&self, statement: &str, params: Value) -> Result<Vec<Value>> {
        let mut batch = self.neo4j_batch(vec![(statement, params)]).await?;
        Ok(batch.pop().unwrap_or_default())
    }

    // ------------------------------------------------------------------
    // Concurrent Health Summary for ALL 7 A100 Capabilities (tokio::join!)
    // ------------------------------------------------------------------

    /// User-initiated check. No repository content, conversation state or executable tool is supplied.
    pub async fn check_model(&self, role: Role) -> Result<Value> {
        let ms = Instant::now();
        let detail = match role {
            Role::Review => {
                let r = self
                    .review_json(
                        "Return a single JSON object with a boolean ok field set to true.",
                        "Configuration check.",
                        128,
                    )
                    .await?;
                anyhow::ensure!(r["ok"] == true, "invalid review result");
                json!({"protocol":r["protocol"]})
            }
            Role::Coding => {
                let mut session = Conversation::default();
                let tools = json!([{"type":"function","name":"confirm","description":"Confirm the check","parameters":{"type":"object","properties":{},"required":[],"additionalProperties":false}}]);
                let r = session
                    .send(
                        &self.http,
                        &self.profiles.coding,
                        Turn {
                            instructions: "Use the confirm function once.",
                            input: json!("Configuration check."),
                            tools: Some(&tools),
                            tokens: 1024,
                            store: false,
                        },
                    )
                    .await?;
                anyhow::ensure!(
                    Self::extract_function_calls(&r)
                        .iter()
                        .any(|c| c.name == "confirm"),
                    "no tool call"
                );
                json!({"protocol":session.protocol().map(|p|p.id())})
            }
            Role::Decision => {
                self.decide(
                    "Health check.",
                    json!({"ok":{"type":"noul","instructions":"Is this a benign ping?"}}),
                )
                .await?;
                json!({"service_default":self.profiles.decision.choice.model.is_empty()})
            }
            Role::Embedding => {
                let vectors = self.embed(&["model check".to_string()]).await?;
                json!({"dimensions":vectors[0].len()})
            }
            Role::Rerank => {
                let result = self
                    .rerank("check", &["check".into(), "hello".into()], 1)
                    .await?;
                anyhow::ensure!(
                    result.first().is_some_and(|(i, _)| *i < 2),
                    "invalid rerank result"
                );
                json!({})
            }
        };
        Ok(json!({"ok":true,"latency_ms":ms.elapsed().as_millis(),"detail":detail}))
    }

    pub async fn health_summary(&self) -> Value {
        // Listing a service does not imply that its configured model is available.
        let models = |t: &crate::inference::Target| {
            let t = t.clone();
            async move {
                let started = Instant::now();
                let list = discover(&self.http, &t.url, &t.key, &t.choice.protocol).await;
                let listed = list.ok().and_then(|data| {
                    data["data"]
                        .as_array()
                        .map(|models| models.iter().any(|m| m["id"] == t.choice.model))
                });
                json!({"ok":listed,"check":"catalog","model":t.choice.model,"latency_ms":started.elapsed().as_millis()})
            }
        };
        let muse_fut = models(&self.profiles.coding);
        let qwen_fut = models(&self.profiles.review);
        let decision_fut = async {
            let t = Instant::now();
            match self
                .decide(
                    "Health check ping.",
                    json!({"ok": {"type": "noul", "instructions": "Is this a benign ping?"}}),
                )
                .await
            {
                Ok(v) => {
                    json!({"ok": true, "latency_ms": t.elapsed().as_millis(), "gpu_ms": v["ms"], "model": self.decision_model()})
                }
                Err(_) => {
                    json!({"ok": false, "error": "probe failed", "model": self.decision_model()})
                }
            }
        };

        let embed_fut = async {
            let t = Instant::now();
            match self.embed(&["shipwright health ping".to_string()]).await {
                Ok(vecs) => {
                    json!({"ok": !vecs.is_empty(), "dim": vecs.first().map(|v| v.len()).unwrap_or(0), "latency_ms": t.elapsed().as_millis(), "model": self.profiles.embedding.choice.model})
                }
                Err(_) => {
                    json!({"ok": false, "error": "probe failed", "model": self.profiles.embedding.choice.model})
                }
            }
        };

        let rerank_fut = async {
            let t = Instant::now();
            match self
                .rerank(
                    "health ping",
                    &["service healthy".to_string(), "unrelated".to_string()],
                    1,
                )
                .await
            {
                Ok(res) => {
                    json!({"ok": !res.is_empty(), "latency_ms": t.elapsed().as_millis(), "model": self.profiles.rerank.choice.model})
                }
                Err(_) => {
                    json!({"ok": false, "error": "probe failed", "model": self.profiles.rerank.choice.model})
                }
            }
        };

        let qdrant_fut = async {
            let t = Instant::now();
            let url = format!("{}/collections", self.cfg.qdrant_url.trim_end_matches('/'));
            match self
                .http
                .get(&url)
                .timeout(Duration::from_secs(5))
                .bearer_auth(&self.cfg.muse_api_key)
                .send()
                .await
            {
                Ok(r) => {
                    json!({"ok": r.status().is_success(), "latency_ms": t.elapsed().as_millis(), "model": "Qdrant"})
                }
                Err(_) => {
                    json!({"ok": false, "error": "probe failed", "model": "Qdrant"})
                }
            }
        };

        let neo4j_fut = async {
            let t = Instant::now();
            match self.neo4j_cypher("RETURN 1 AS ok", json!({})).await {
                Ok(rows) => {
                    json!({"ok": rows.first().and_then(|r| r["ok"].as_i64()) == Some(1), "latency_ms": t.elapsed().as_millis(), "model": "Neo4j"})
                }
                Err(_) => {
                    json!({"ok": false, "error": "probe failed", "model": "Neo4j"})
                }
            }
        };

        let (muse, qwen4, decision, embedding, rerank, qdrant, neo4j) = tokio::join!(
            muse_fut,
            qwen_fut,
            decision_fut,
            embed_fut,
            rerank_fut,
            qdrant_fut,
            neo4j_fut
        );

        json!({
            "muse": muse,
            "qwen4": qwen4,
            "decision": decision,
            "embedding": embedding,
            "rerank": rerank,
            "qdrant": qdrant,
            "neo4j": neo4j
        })
    }
}
