#[path = "hybrid.rs"]
mod hybrid;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use futures_util::{stream, StreamExt, TryStreamExt};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use uuid::Uuid;

use crate::a100::A100Gateway;
use crate::db::Database;
use crate::gitlab::GitLabClient;
use crate::graph::CodeGraphService;
use crate::models::{now_iso, MemoryRecord};

const CODE_EXTS: &[&str] = &[
    "py", "rs", "ts", "tsx", "js", "jsx", "go", "java", "yaml", "yml", "json", "toml", "sql", "md",
];

fn should_index(path: &str) -> bool {
    let p = Path::new(path);
    for comp in p.components() {
        let s = comp.as_os_str().to_string_lossy();
        if matches!(
            s.as_ref(),
            ".git"
                | "node_modules"
                | ".venv"
                | "venv"
                | "__pycache__"
                | "dist"
                | "build"
                | ".next"
                | "target"
        ) {
            return false;
        }
    }
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if matches!(
        name,
        "Dockerfile"
            | "Makefile"
            | ".gitlab-ci.yml"
            | "pyproject.toml"
            | "Cargo.toml"
            | "requirements.txt"
            | "package.json"
    ) {
        return true;
    }
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    CODE_EXTS.contains(&ext.as_str())
}

fn point_uuid(key: &str) -> String {
    Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("shipwright:{key}").as_bytes()).to_string()
}

struct Chunk {
    path: String,
    start_line: usize,
    end_line: usize,
    text: String,
}

fn chunk_file(path: &str, content: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    let step = 65usize;
    let size = 80usize;
    let mut start = 0usize;
    while start < lines.len() {
        let end = (start + size).min(lines.len());
        let snippet = lines[start..end].join("\n").trim().to_string();
        if !snippet.is_empty() {
            out.push(Chunk {
                path: path.to_string(),
                start_line: start + 1,
                end_line: end,
                text: format!("FILE: {path} (L{}-L{})\n{snippet}", start + 1, end),
            });
        }
        if end >= lines.len() {
            break;
        }
        start += step;
    }
    out
}

// Small process-local cache. Never share a blob across projects or embedding spaces.
// Immutable blob IDs allow reuse across commits. A cold worker can always rebuild.
type Blob = (String, Vec<Vec<f32>>);
#[derive(Default)]
pub struct IndexCache {
    data: HashMap<String, Blob>,
    bytes: usize,
}
impl IndexCache {
    fn put(&mut self, key: String, content: &str, vectors: &[Vec<f32>]) {
        const LIMIT: usize = 32 * 1024 * 1024;
        let bytes = content.len()
            + key.len()
            + 128
            + vectors.iter().map(|v| v.len() * 4 + 24).sum::<usize>();
        if bytes > LIMIT {
            return;
        }
        if self.bytes + bytes > LIMIT {
            self.data.clear();
            self.bytes = 0;
        }
        self.data
            .insert(key, (content.to_owned(), vectors.to_vec()));
        self.bytes += bytes;
    }
}
pub struct MemoryService {
    db: Arc<Database>,
    a100: Arc<A100Gateway>,
    gitlab: Arc<GitLabClient>,
    pub graph: Arc<CodeGraphService>,
}

impl MemoryService {
    pub fn new(
        db: Arc<Database>,
        a100: Arc<A100Gateway>,
        gitlab: Arc<GitLabClient>,
        graph: Arc<CodeGraphService>,
    ) -> Self {
        Self {
            db,
            a100,
            gitlab,
            graph,
        }
    }

    pub fn col_code(&self) -> String {
        self.a100.collection_name("code")
    }

    pub fn col_failures(&self) -> String {
        self.a100.collection_name("failures")
    }

    pub fn col_incidents(&self) -> String {
        self.a100.collection_name("incidents")
    }

    pub async fn has_active_code(&self, pid: i64, was_indexed: bool) -> Result<bool> {
        if self.a100.embedding_space().is_empty() && was_indexed {
            // A v3 repository may predate versioned indexes.
            return Ok(true);
        }
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM code_index_heads WHERE project_id=$1 AND space=$2)",
        )
        .bind(pid)
        .bind(self.a100.embedding_space())
        .fetch_one(&self.db.pool)
        .await?)
    }

    pub async fn build_index(
        &self,
        gitlab_project_id: i64,
        git_ref: Option<&str>,
        force: bool,
    ) -> Result<Value> {
        let proj = self.gitlab.get_project(gitlab_project_id).await?;
        let branch = git_ref
            .unwrap_or_else(|| proj["default_branch"].as_str().unwrap_or("main"))
            .to_string();
        let commit = self.gitlab.get_commit(gitlab_project_id, &branch).await?;
        let commit_sha = commit["id"].as_str().unwrap_or("").to_string();
        let project_path = proj["path_with_namespace"]
            .as_str()
            .unwrap_or("")
            .to_string();
        anyhow::ensure!(!commit_sha.is_empty(), "missing index commit");
        let space = self.a100.embedding_space();
        let original: Option<String> = sqlx::query_scalar(
            "SELECT version FROM code_index_heads WHERE project_id=$1 AND space=$2",
        )
        .bind(gitlab_project_id)
        .bind(space)
        .fetch_optional(&self.db.pool)
        .await?;
        let prefix = format!("v2-{commit_sha}-");
        if !force
            && original.as_deref().is_some_and(|v| v.starts_with(&prefix))
            && self
                .db
                .get_repository_by_gitlab_id(gitlab_project_id)
                .await?
                .is_some_and(|r| r.indexed_commit_sha.as_deref() == Some(&commit_sha))
        {
            return Ok(
                json!({"gitlab_project_id":gitlab_project_id,"project_path":project_path,"branch":branch,
                "commit_sha":commit_sha,"status":"unchanged","chunks_indexed":0,"files_indexed":0}),
            );
        }
        let version = format!("{prefix}{}", Uuid::new_v4());

        let tree = self
            .gitlab
            .list_tree(gitlab_project_id, &commit_sha)
            .await?;
        let selected: Vec<_> = tree
            .into_iter()
            .filter_map(|row| {
                let path = row["path"].as_str()?;
                let blob = row["id"].as_str().filter(|id| {
                    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
                });
                let key = blob.map(|id| format!("{gitlab_project_id}/{space}/{id}/{path}"));
                should_index(path).then_some((path.to_owned(), key))
            })
            .collect();
        anyhow::ensure!(
            selected.len() <= 1000,
            "source tree too large for automatic indexing"
        );
        let cache = &self.a100.index_cache;
        let hash = &commit_sha;
        let sources: Vec<_> = stream::iter(selected)
            .map(|(path, key)| async move {
                let cached = if force {
                    None
                } else {
                    key.as_ref()
                        .and_then(|k| cache.lock().ok()?.data.get(k).cloned())
                };
                if let Some((raw, vectors)) = cached {
                    return Ok::<_, anyhow::Error>((path, key, raw, Some(vectors)));
                }
                let raw = self
                    .gitlab
                    .get_raw_file(gitlab_project_id, &path, hash)
                    .await?;
                Ok((path, key, raw, None))
            })
            .buffered(4)
            .try_collect()
            .await?;
        let mut files_content = HashMap::new();
        let mut all_chunks = Vec::new();
        let mut reused = Vec::new();
        let mut fill = Vec::new();
        for (path, key, raw, vectors) in sources {
            if raw.len() > 120000 {
                continue;
            }
            let start = all_chunks.len();
            all_chunks.extend(chunk_file(&path, &raw));
            let end = all_chunks.len();
            if let Some(v) = vectors.filter(|v| v.len() == end - start) {
                reused.extend(v.into_iter().map(Some));
            } else {
                reused.resize(end, None);
                if let Some(k) = key {
                    fill.push((k, path.clone(), start..end));
                }
            }
            files_content.insert(path, raw);
        }
        anyhow::ensure!(
            !all_chunks.is_empty(),
            "empty code index will not replace the active version"
        );
        let col_code = self.col_code();
        let mut chunks_upserted = 0usize;
        if !all_chunks.is_empty() {
            let texts = all_chunks
                .iter()
                .zip(&reused)
                .filter(|(_, v)| v.is_none())
                .map(|(c, _)| c.text.clone())
                .collect::<Vec<_>>();
            let new_vectors = self.a100.embed(&texts).await?;
            anyhow::ensure!(new_vectors.len() == texts.len(), "missing code vectors");
            let mut fresh = new_vectors.into_iter();
            let vecs = reused
                .into_iter()
                .map(|v| {
                    v.or_else(|| fresh.next())
                        .ok_or_else(|| anyhow::anyhow!("missing code vector"))
                })
                .collect::<Result<Vec<_>>>()?;
            if let Ok(mut cache) = cache.lock() {
                for (key, path, range) in fill {
                    cache.put(key, &files_content[&path], &vecs[range]);
                }
            }
            sqlx::query("INSERT INTO retired_indexes(project_id,version,eligible_at,space) VALUES($1,$2,now()+interval '1 day',$3)")
                .bind(gitlab_project_id)
                .bind(&version).bind(space)
                .execute(&self.db.pool)
                .await?;
            let mut points = Vec::with_capacity(all_chunks.len());
            for (chunk, vec) in all_chunks.iter().zip(vecs) {
                let mut h = Sha1::new();
                h.update(format!(
                    "{gitlab_project_id}:{version}:{}:{}",
                    chunk.path, chunk.start_line
                ));
                let digest = hex::encode(h.finalize());
                points.push(json!({
                    "id": point_uuid(&digest),
                    "vector": vec,
                    "payload": {
                        "kind": "code",
                        "version":version,
                        "gitlab_project_id": gitlab_project_id,
                        "project_path": project_path,
                        "path": chunk.path,
                        "start_line": chunk.start_line,
                        "end_line": chunk.end_line,
                        "commit_sha": commit_sha,
                        "text": chunk.text.chars().take(3500).collect::<String>()
                    }
                }));
            }
            chunks_upserted = self.a100.qdrant_upsert(&col_code, &points).await?;
        }

        anyhow::ensure!(
            chunks_upserted == all_chunks.len(),
            "incomplete index write"
        );
        self.gitlab
            .require_head(gitlab_project_id, &branch, &commit_sha)
            .await?;
        let graph_stats = self
            .graph
            .build_for_files(gitlab_project_id, &files_content)
            .await;
        let mut tx = self.db.pool.begin().await?;
        // Take a fresh statement snapshot after waiting for any other publisher.
        sqlx::query("SELECT 1 FROM repositories WHERE gitlab_project_id=$1 FOR UPDATE")
            .bind(gitlab_project_id)
            .fetch_one(&mut *tx)
            .await?;
        let current: Option<String> = sqlx::query_scalar(
            "SELECT version FROM code_index_heads WHERE project_id=$1 AND space=$2",
        )
        .bind(gitlab_project_id)
        .bind(space)
        .fetch_optional(&mut *tx)
        .await?;
        anyhow::ensure!(current == original, "another index completed first");
        if space.is_empty() {
            sqlx::query("INSERT INTO code_indexes VALUES($1,$2,now()) ON CONFLICT(project_id) DO UPDATE SET version=excluded.version,indexed_at=now()")
            .bind(gitlab_project_id).bind(&version).execute(&mut *tx).await?;
        } else {
            sqlx::query("INSERT INTO embedding_indexes(project_id,space,version) VALUES($1,$2,$3)
                ON CONFLICT(project_id,space) DO UPDATE SET version=excluded.version,indexed_at=now()")
              .bind(gitlab_project_id).bind(space).bind(&version).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE repositories SET indexed_commit_sha=$2,indexed_chunks=$3,indexed_nodes=$4,indexed_edges=$5,indexed_at=$6,updated_at=$6 WHERE gitlab_project_id=$1")
            .bind(gitlab_project_id).bind(&commit_sha).bind(chunks_upserted as i64).bind(graph_stats["nodes"].as_i64().unwrap_or(0))
            .bind(graph_stats["edges"].as_i64().unwrap_or(0)).bind(now_iso()).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM retired_indexes WHERE project_id=$1 AND version=$2")
            .bind(gitlab_project_id)
            .bind(&version)
            .execute(&mut *tx)
            .await?;
        if original.is_some() || space.is_empty() {
            sqlx::query("INSERT INTO retired_indexes(project_id,version,eligible_at,space) VALUES($1,$2,now()+interval '1 hour',$3) ON CONFLICT DO NOTHING")
                .bind(gitlab_project_id).bind(original.as_deref().unwrap_or("legacy")).bind(space).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(json!({
            "gitlab_project_id": gitlab_project_id,
            "project_path": project_path,
            "branch": branch,
            "commit_sha": commit_sha,
            "files_indexed": files_content.len(),
            "chunks_indexed": chunks_upserted,
            "graph_nodes": graph_stats["nodes"],
            "graph_edges": graph_stats["edges"],
            "neo4j_synced": graph_stats["neo4j_synced"]
        }))
    }

    pub async fn clean_retired(&self) -> Result<usize> {
        let rows=sqlx::query_as::<_,(i64,String,String)>("SELECT project_id,version,space FROM retired_indexes q WHERE eligible_at<now()
            AND NOT EXISTS (SELECT 1 FROM code_index_heads i WHERE i.project_id=q.project_id AND i.space=q.space AND i.version=q.version)
            ORDER BY eligible_at LIMIT 10")
            .fetch_all(&self.db.pool).await?;
        let mut cleaned = 0;
        for (pid, version, space) in &rows {
            let collection = self.a100.collection_in(space, "code");
            if let Err(e) = self
                .a100
                .delete_code_version(&collection, *pid, version)
                .await
            {
                tracing::warn!(error=%e,space,"retired vector cleanup deferred");
                sqlx::query("UPDATE retired_indexes SET eligible_at=now()+interval '30 minutes' WHERE project_id=$1 AND version=$2 AND space=$3")
                    .bind(pid).bind(version).bind(space).execute(&self.db.pool).await?;
                continue;
            }
            cleaned += sqlx::query(
                "DELETE FROM retired_indexes WHERE project_id=$1 AND version=$2 AND space=$3",
            )
            .bind(pid)
            .bind(version)
            .bind(space)
            .execute(&self.db.pool)
            .await?
            .rows_affected() as usize;
        }
        Ok(cleaned)
    }

    pub async fn search_and_rerank(
        &self,
        query: &str,
        collection: &str,
        gitlab_project_id: Option<i64>,
        limit: usize,
        top_k: usize,
        use_rerank: bool,
    ) -> Vec<Value> {
        // Optional context must not prevent a review when retrieval is offline.
        self.search_collections(
            query,
            &[("", collection.to_string())],
            gitlab_project_id,
            limit,
            top_k,
            use_rerank,
        )
        .await
        .map(|(hits, _)| hits)
        .unwrap_or_default()
    }

    async fn search_filter(
        &self,
        collection: &str,
        gitlab_project_id: Option<i64>,
    ) -> Result<Option<Value>> {
        let filter = if collection == self.col_code() {
            let versions=sqlx::query_as::<_,(i64,Option<String>)>("SELECT r.gitlab_project_id,i.version FROM repositories r LEFT JOIN code_index_heads i ON i.project_id=r.gitlab_project_id AND i.space=$2 WHERE $1::bigint IS NULL OR r.gitlab_project_id=$1")
                .bind(gitlab_project_id).bind(self.a100.embedding_space()).fetch_all(&self.db.pool).await?;
            anyhow::ensure!(!versions.is_empty(), "no indexed repository");
            let choices: Vec<_> = versions
                .into_iter()
                .map(|(pid, version)| {
                    let active = match version {
                        Some(v) => json!({"key":"version","match":{"value":v}}),
                        None => json!({"is_empty":{"key":"version"}}),
                    };
                    json!({"must":[{"key":"gitlab_project_id","match":{"value":pid}},active]})
                })
                .collect();
            Some(json!({"should":choices}))
        } else {
            gitlab_project_id
                .map(|pid| json!({"must":[{"key":"gitlab_project_id","match":{"value":pid}}]}))
        };
        Ok(filter)
    }

    async fn search_hits(
        &self,
        query: &str,
        collection: &str,
        vector: Option<&[f32]>,
        pid: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let filter = self.search_filter(collection, pid).await?;
        if collection == self.col_code() {
            return self
                .hybrid_candidates(
                    query,
                    collection,
                    vector,
                    filter.ok_or_else(|| anyhow::anyhow!("missing project filter"))?,
                    limit,
                )
                .await;
        }
        let vector = vector.ok_or_else(|| anyhow::anyhow!("missing query embedding"))?;
        let mut hits = self
            .a100
            .qdrant_search(collection, vector.to_vec(), limit, filter)
            .await?;
        for (i, h) in hits.iter_mut().enumerate() {
            h["rrf"] = json!(1.0 / (61.0 + i as f64));
        }
        Ok(hits)
    }

    /// Embed the query once. Scores from independent reranker calls are not directly comparable.
    pub async fn search_collections(
        &self,
        query: &str,
        collections: &[(&str, String)],
        gitlab_project_id: Option<i64>,
        limit: usize,
        top_k: usize,
        use_rerank: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let vector = self
            .a100
            .embed(&[query.to_string()])
            .await
            .ok()
            .and_then(|mut v| v.pop());
        let mut raw_hits = Vec::new();
        let mut available = false;
        for (label, collection) in collections {
            let mut hits = match self
                .search_hits(
                    query,
                    collection,
                    vector.as_deref(),
                    gitlab_project_id,
                    limit,
                )
                .await
            {
                Ok(rows) => {
                    available = true;
                    rows
                }
                Err(err) => {
                    tracing::warn!(error=%err,"retrieval source unavailable");
                    continue;
                }
            };
            if !label.is_empty() {
                for hit in &mut hits {
                    if hit["payload"].is_object() {
                        hit["payload"]["collection"] = json!(label);
                    }
                }
            }
            raw_hits.extend(hits);
        }
        anyhow::ensure!(available, "all retrieval sources unavailable");
        self.rank_hits(query, raw_hits, top_k, use_rerank).await
    }
    async fn rank_hits(
        &self,
        query: &str,
        mut raw_hits: Vec<Value>,
        top_k: usize,
        use_rerank: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let score = |hit: &Value| hit["rrf"].as_f64().unwrap_or_default();
        raw_hits.sort_by(|a, b| score(b).total_cmp(&score(a)));
        let docs: Vec<String> = raw_hits
            .iter()
            .map(|h| {
                h["payload"]["text"]
                    .as_str()
                    .or_else(|| h["payload"]["summary"].as_str())
                    .unwrap_or("")
                    .to_string()
            })
            .collect();

        if use_rerank && docs.len() > 1 {
            if let Ok(ranked) = self.a100.rerank(query, &docs, top_k).await {
                let mut out = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for (idx, rel_score) in ranked {
                    if !rel_score.is_finite() || !seen.insert(idx) {
                        continue;
                    }
                    if let Some(hit) = raw_hits.get(idx) {
                        let mut obj = hit["payload"].as_object().cloned().unwrap_or_default();
                        obj.insert("vector_score".into(), hit["score"].clone());
                        obj.insert(
                            "rerank_score".to_string(),
                            json!((rel_score * 10000.0).round() / 10000.0),
                        );
                        out.push(Value::Object(obj));
                    }
                }
                if out.len() >= top_k.min(raw_hits.len()) {
                    out.truncate(top_k);
                    return Ok((out, true));
                }
            }
        }

        let hits = raw_hits
            .into_iter()
            .take(top_k)
            .map(|hit| {
                let mut obj = hit["payload"].as_object().cloned().unwrap_or_default();
                obj.insert("vector_score".into(), hit["score"].clone());
                Value::Object(obj)
            })
            .collect();
        Ok((hits, false))
    }

    pub async fn retrieve_impact_context(
        &self,
        gitlab_project_id: i64,
        diff_summary: &str,
        changed_files: &[String],
    ) -> Value {
        let query = format!(
            "Changed files: {}\n{}",
            changed_files
                .iter()
                .take(15)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            diff_summary.chars().take(2500).collect::<String>()
        );
        let col_code = self.col_code();
        let col_inc = self.col_incidents();
        let col_fail = self.col_failures();

        let (graph_impact, embeddings) = tokio::join!(
            self.graph.blast_radius(gitlab_project_id, changed_files),
            self.a100.embed(std::slice::from_ref(&query))
        );
        let vector = embeddings.ok().and_then(|mut v| v.pop());
        let search = |collection: String, limit, top_k| {
            let vector = &vector;
            let query = &query;
            async move {
                let Ok(raw) = self
                    .search_hits(
                        query,
                        &collection,
                        vector.as_deref(),
                        Some(gitlab_project_id),
                        limit,
                    )
                    .await
                else {
                    return vec![];
                };
                self.rank_hits(query, raw, top_k, true)
                    .await
                    .map(|(hits, _)| hits)
                    .unwrap_or_default()
            }
        };
        let (semantic_code, similar_incidents, similar_failures) = tokio::join!(
            search(col_code, 14, 6),
            search(col_inc, 8, 3),
            search(col_fail, 8, 3)
        );

        let changed_set: std::collections::HashSet<&String> = changed_files.iter().collect();
        let cross: Vec<Value> = semantic_code
            .iter()
            .filter(|c| {
                c["path"]
                    .as_str()
                    .map(|p| !changed_set.contains(&p.to_string()))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        let final_code: Vec<Value> = if cross.is_empty() {
            semantic_code.into_iter().take(4).collect()
        } else {
            cross.into_iter().take(5).collect()
        };

        json!({
            "graph": graph_impact,
            "semantic_code": final_code,
            "similar_incidents": similar_incidents,
            "similar_failures": similar_failures
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_ci_fix(
        &self,
        gitlab_project_id: i64,
        project_path: &str,
        title: &str,
        error_excerpt: &str,
        root_cause: &str,
        patch_diff: &str,
        files: &[String],
    ) -> Result<MemoryRecord> {
        let rec = self
            .db
            .add_memory(&MemoryRecord {
                id: String::new(),
                kind: "ci_fix".to_string(),
                gitlab_project_id,
                project_path: project_path.to_string(),
                title: title.to_string(),
                summary: error_excerpt.chars().take(500).collect(),
                files: files.to_vec(),
                root_cause: root_cause.to_string(),
                resolution: patch_diff.chars().take(2000).collect(),
                qdrant_point_id: None,
                created_at: String::new(),
            })
            .await?;
        let text = format!(
            "CI FIX: {title}\nProject: {project_path}\nFiles: {}\nRoot cause: {root_cause}\nError:\n{}\nPatch:\n{}",
            files.join(", "),
            error_excerpt.chars().take(1500).collect::<String>(),
            patch_diff.chars().take(1500).collect::<String>()
        );
        if let Ok(vecs) = self.a100.embed(std::slice::from_ref(&text)).await {
            if let Some(vec) = vecs.into_iter().next() {
                let col = self.col_failures();
                let _ = self
                    .a100
                    .qdrant_upsert(
                        &col,
                        &[json!({
                            "id": point_uuid(&rec.id),
                            "vector": vec,
                            "payload": {
                                "memory_id": rec.id,
                                "kind": "ci_fix",
                                "gitlab_project_id": gitlab_project_id,
                                "project_path": project_path,
                                "title": title,
                                "root_cause": root_cause,
                                "files": files,
                                "text": text.chars().take(3500).collect::<String>()
                            }
                        })],
                    )
                    .await;
            }
        }
        self.graph
            .record_delivery_event(
                gitlab_project_id,
                &rec.id,
                "ci_fix",
                title,
                root_cause,
                files,
            )
            .await;
        Ok(rec)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_incident(
        &self,
        gitlab_project_id: i64,
        project_path: &str,
        title: &str,
        summary: &str,
        root_cause: &str,
        resolution: &str,
        files: &[String],
    ) -> Result<MemoryRecord> {
        let rec = self
            .db
            .add_memory(&MemoryRecord {
                id: String::new(),
                kind: "incident".to_string(),
                gitlab_project_id,
                project_path: project_path.to_string(),
                title: title.to_string(),
                summary: summary.to_string(),
                files: files.to_vec(),
                root_cause: root_cause.to_string(),
                resolution: resolution.to_string(),
                qdrant_point_id: None,
                created_at: String::new(),
            })
            .await?;
        let text = format!(
            "INCIDENT: {title}\nProject: {project_path}\nFiles: {}\nSummary: {summary}\nRoot cause: {root_cause}\nResolution: {resolution}",
            files.join(", ")
        );
        if let Ok(vecs) = self.a100.embed(std::slice::from_ref(&text)).await {
            if let Some(vec) = vecs.into_iter().next() {
                let col = self.col_incidents();
                let _ = self
                    .a100
                    .qdrant_upsert(
                        &col,
                        &[json!({
                            "id": point_uuid(&rec.id),
                            "vector": vec,
                            "payload": {
                                "memory_id": rec.id,
                                "kind": "incident",
                                "gitlab_project_id": gitlab_project_id,
                                "project_path": project_path,
                                "title": title,
                                "summary": summary,
                                "root_cause": root_cause,
                                "resolution": resolution,
                                "files": files,
                                "text": text.chars().take(3500).collect::<String>()
                            }
                        })],
                    )
                    .await;
            }
        }
        self.graph
            .record_delivery_event(
                gitlab_project_id,
                &rec.id,
                "incident",
                title,
                summary,
                files,
            )
            .await;
        Ok(rec)
    }

    pub async fn stats(&self) -> Value {
        let c1 = self.col_code();
        let c2 = self.col_failures();
        let c3 = self.col_incidents();
        let (code_info, fail_info, inc_info, graph_ov) = tokio::join!(
            self.a100.qdrant_collection_info(&c1),
            self.a100.qdrant_collection_info(&c2),
            self.a100.qdrant_collection_info(&c3),
            self.graph.overview(None),
        );
        let recent_fixes = self
            .db
            .list_memory(Some("ci_fix"), 15)
            .await
            .unwrap_or_default();
        let recent_incidents = self
            .db
            .list_memory(Some("incident"), 15)
            .await
            .unwrap_or_default();
        json!({
            "collections": {
                "code": code_info,
                "failures": fail_info,
                "incidents": inc_info
            },
            "graph": graph_ov,
            "recent_ci_fixes": recent_fixes,
            "recent_incidents": recent_incidents
        })
    }
}
