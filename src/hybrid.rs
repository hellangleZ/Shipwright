//! Combine independent keyword and vector candidates before cross-encoder reranking.
use super::{chunk_file, MemoryService};
use crate::sandbox::SandboxManager;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

fn terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms: Vec<_> = query
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .filter(|word| (3..=72).contains(&word.len()) && word.chars().any(char::is_alphabetic))
        .filter(|word| {
            !matches!(
                word.to_lowercase().as_str(),
                "and"
                    | "the"
                    | "this"
                    | "that"
                    | "changed"
                    | "files"
                    | "from"
                    | "with"
                    | "for"
                    | "return"
                    | "let"
                    | "var"
                    | "const"
                    | "def"
                    | "function"
                    | "pub"
                    | "true"
                    | "false"
                    | "self"
                    | "null"
                    | "async"
                    | "src"
                    | "main"
                    | "test"
                    | "import"
                    | "class"
                    | "none"
                    | "into"
                    | "string"
            )
        })
        .filter(|word| seen.insert(word.to_lowercase()))
        .take(96)
        .map(str::to_owned)
        .collect();
    terms.sort_by_key(|s| {
        std::cmp::Reverse((
            s.contains('_') || s.chars().skip(1).any(char::is_uppercase),
            s.len().min(16),
        ))
    });
    terms.truncate(6);
    terms
}

fn score(path: &str, source: &str, terms: &[String]) -> usize {
    let lower = source.to_lowercase();
    let name = path.to_lowercase();
    terms
        .iter()
        .map(|term| {
            let t = term.to_lowercase();
            let hits = lower.matches(&t).take(4).count();
            if hits == 0 && !name.contains(&t) {
                return 0;
            }
            let declaration = [
                "fn ",
                "def ",
                "func ",
                "function ",
                "class ",
                "struct ",
                "type ",
                "const ",
            ]
            .iter()
            .any(|prefix| source.contains(&format!("{prefix}{term}")));
            hits + 3 * usize::from(name.contains(&t))
                + 5 * usize::from(declaration)
                + 2 * usize::from(source.contains(term))
        })
        .sum()
}

// Rank positions combine safely across services with unrelated score scales.
fn fuse(dense: Vec<Value>, lexical: Vec<Value>, limit: usize) -> Vec<Value> {
    let mut buckets = Vec::<Value>::new();
    let mut positions = HashMap::new();
    for (name, hits) in [("vector", dense), ("keyword", lexical)] {
        let mut seen = HashSet::new();
        for (rank, mut hit) in hits.into_iter().take(limit).enumerate() {
            let p = &hit["payload"];
            let Some(path) = p["path"].as_str() else {
                continue;
            };
            let key = (
                p["gitlab_project_id"].as_i64(),
                path.to_owned(),
                p["start_line"].as_u64(),
            );
            if !seen.insert(key.clone()) {
                continue;
            }
            let idx = *positions.entry(key).or_insert_with(|| {
                hit["rrf"] = json!(0.0);
                hit["payload"]["retrieval"] = json!(name);
                buckets.push(hit);
                buckets.len() - 1
            });
            let h = &mut buckets[idx];
            if h["payload"]["retrieval"] != name {
                h["payload"]["retrieval"] = json!("hybrid")
            }
            h["rrf"] = json!(h["rrf"].as_f64().unwrap_or_default() + 1.0 / (61.0 + rank as f64));
        }
    }
    buckets.sort_by(|a, b| {
        b["rrf"]
            .as_f64()
            .partial_cmp(&a["rrf"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    buckets
}

impl MemoryService {
    pub(super) async fn hybrid_candidates(
        &self,
        query: &str,
        collection: &str,
        vector: Option<&[f32]>,
        scope: Value,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let terms = terms(query);
        let dense = async {
            let vector = vector.ok_or_else(|| anyhow::anyhow!("embedding unavailable"))?;
            self.a100
                .qdrant_search(collection, vector.to_vec(), limit, Some(scope.clone()))
                .await
        };
        let (dense, lexical) = tokio::join!(
            dense,
            self.a100
                .code_matches(collection, scope.clone(), &terms, (limit * 3).min(64))
        );
        if dense.is_err() && (lexical.is_err() || terms.is_empty()) {
            return dense;
        }
        let mut hits = lexical.unwrap_or_default();
        hits.sort_by_cached_key(|h| {
            std::cmp::Reverse(score(
                h["payload"]["path"].as_str().unwrap_or(""),
                h["payload"]["text"].as_str().unwrap_or(""),
                &terms,
            ))
        });
        Ok(fuse(dense.unwrap_or_default(), hits, limit))
    }

    /// Vectors only nominate paths. Never show the agent stale text from the default branch.
    pub async fn workspace_search(
        &self,
        pid: i64,
        root: &Path,
        sandbox: Arc<SandboxManager>,
        query: &str,
        pattern: &str,
    ) -> Result<String> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 1200,
            "Use a concise code query"
        );
        let collection = self.col_code();
        let vector_candidates = async {
            let vector = self
                .a100
                .embed(&[query.to_owned()])
                .await?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("empty query vector"))?;
            let filter = self.search_filter(&collection, Some(pid)).await?;
            self.a100
                .qdrant_search(&collection, vector, 12, filter)
                .await
        };
        let dense = vector_candidates.await.unwrap_or_default();
        let dir = root.to_owned();
        let terms = terms(query);
        let glob = pattern.to_owned();
        let candidates=tokio::task::spawn_blocking(move||->Result<Vec<Value>>{
            let mut nominations=HashMap::new();
            for (i,hit) in dense.iter().enumerate(){
                let payload=&hit["payload"];
                if payload["gitlab_project_id"].as_i64()!=Some(pid){continue}
                if let Some(path)=payload["path"].as_str(){
                    nominations.insert((path,payload["start_line"].as_u64().unwrap_or(1) as usize),i);
                }
            }
            let mut lexical=Vec::new();
            let mut refreshed=Vec::new();
            for path in sandbox.glob_files(&dir,&glob)? {
                let Some(source)=sandbox.search_source(&dir,&path) else{continue};
                for chunk in chunk_file(&path,&source){
                    let rank=score(&path,&chunk.text,&terms);
                    let vector=nominations.get(&(path.as_str(),chunk.start_line));
                    if rank==0 && vector.is_none(){continue}
                    let mut hit=json!({"payload":{"gitlab_project_id":pid,"path":path,"start_line":chunk.start_line,
                        "end_line":chunk.end_line,"text":chunk.text.chars().take(3500).collect::<String>()}});
                    if rank>0 {
                        lexical.push((rank,hit.clone()));
                        if lexical.len()>32 {lexical.sort_by_key(|(s,_)|std::cmp::Reverse(*s));lexical.truncate(12);}
                    }
                    if let Some(idx)=vector {hit["score"]=dense[*idx]["score"].clone();refreshed.push((*idx,hit));}
                }
            }
            lexical.sort_by_key(|(s,_)|std::cmp::Reverse(*s));
            refreshed.sort_by_key(|(i,_)| *i);
            Ok(fuse(refreshed.into_iter().map(|(_,v)|v).collect(),lexical.into_iter().map(|(_,v)|v).collect(),12))
        }).await??;
        if candidates.is_empty() {
            return Ok("No matching code in this checkout. Try grep_search or find_symbol.".into());
        }
        let (results, _) = self.rank_hits(query, candidates, 5, true).await?;
        Ok(results
            .iter()
            .filter_map(|v| v["text"].as_str())
            .map(|s| s.chars().take(1150).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fusion_deduplicates_per_project_and_lifts_shared_matches() {
        let hit = |p, path| json!({"payload":{"gitlab_project_id":p,"path":path,"start_line":1}});
        let rows = fuse(
            vec![hit(1, "other.rs"), hit(1, "shared.rs")],
            vec![hit(1, "shared.rs"), hit(2, "shared.rs"), hit(1, "only.rs")],
            5,
        );
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["payload"]["retrieval"], "hybrid");
        assert_eq!(rows[0]["payload"]["path"], "shared.rs");
        assert!(terms("Changed files: src/payments.rs fn total_cost")
            .contains(&"total_cost".to_owned()));
    }
}
