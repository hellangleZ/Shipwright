use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use regex::Regex;
use serde_json::{json, Value};

use crate::a100::A100Gateway;

pub fn is_test_file(path: &str) -> bool {
    let low = path.to_lowercase();
    let fname = Path::new(&low)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    low.starts_with("tests/")
        || low.contains("/tests/")
        || fname.starts_with("test_")
        || fname.contains(".test.")
        || fname.contains(".spec.")
}

fn node_type_for(path: &str) -> &'static str {
    if is_test_file(path) {
        return "test";
    }
    let low = path.to_lowercase();
    if low.ends_with(".yaml")
        || low.ends_with(".yml")
        || low.ends_with(".toml")
        || low.ends_with(".json")
        || low.ends_with(".sql")
        || low.contains("dockerfile")
        || low.contains(".gitlab-ci")
    {
        return "config";
    }
    "file"
}

fn module_candidates(path: &str) -> Vec<String> {
    let p = Path::new(path);
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
    if !matches!(ext, "py" | "rs" | "go") {
        return vec![];
    }
    let no_ext = p.with_extension("");
    let mut parts: Vec<String> = no_ext
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if matches!(
        parts.last().map(|s| s.as_str()),
        Some("__init__") | Some("mod")
    ) {
        parts.pop();
    }
    if parts.is_empty() {
        return vec![];
    }
    let mut cands = vec![parts.join(".")];
    if parts[0] == "src" && parts.len() > 1 {
        cands.push(parts[1..].join("."));
    }
    if let Some(last) = parts.last() {
        cands.push(last.clone());
    }
    cands
}

pub struct CodeGraphService {
    a100: Arc<A100Gateway>,
    py_from_re: Regex,
    py_imp_re: Regex,
    py_sym_re: Regex,
    js_imp_re: Regex,
    rs_use_re: Regex,
    go_imp_re: Regex,
}

impl CodeGraphService {
    pub fn new(a100: Arc<A100Gateway>) -> Self {
        Self {
            a100,
            py_from_re: Regex::new(
                r"(?m)^\s*from\s+(\.*[A-Za-z0-9_\.]+)\s+import\s+([A-Za-z0-9_,\s]+)",
            )
            .unwrap(),
            py_imp_re: Regex::new(r"(?m)^\s*import\s+([A-Za-z0-9_\.]+)").unwrap(),
            py_sym_re: Regex::new(r"(?m)^(?:async\s+def|def|class)\s+([A-Za-z_][A-Za-z0-9_]*)")
                .unwrap(),
            js_imp_re: Regex::new(r#"(?:import\s+.*?from\s+|require\s*\()\s*['"]([^'"]+)['"]"#)
                .unwrap(),
            rs_use_re: Regex::new(r"(?m)^\s*use\s+crate::([A-Za-z0-9_]+)").unwrap(),
            go_imp_re: Regex::new(r#"(?m)^\s*(?:import\s+)?"([^"]+)"#).unwrap(),
        }
    }

    pub async fn ensure_indexes(&self) {
        let _ = self
            .a100
            .neo4j_batch(vec![
                (
                    "CREATE INDEX code_node_proj_path IF NOT EXISTS FOR (n:CodeNode) ON (n.gitlab_project_id, n.path)",
                    json!({}),
                ),
                (
                    "CREATE INDEX code_node_id IF NOT EXISTS FOR (n:CodeNode) ON (n.node_id)",
                    json!({}),
                ),
                (
                    "CREATE INDEX delivery_event_id IF NOT EXISTS FOR (e:DeliveryEvent) ON (e.event_id)",
                    json!({}),
                ),
            ])
            .await;
    }

    pub async fn build_for_files(
        &self,
        gitlab_project_id: i64,
        files_content: &HashMap<String, String>,
    ) -> Value {
        let mut all_paths: Vec<String> = files_content.keys().cloned().collect();
        all_paths.sort();
        let path_set: HashSet<String> = all_paths.iter().cloned().collect();

        let mut mod_to_path: HashMap<String, String> = HashMap::new();
        for rel in &all_paths {
            for cand in module_candidates(rel) {
                mod_to_path.entry(cand).or_insert_with(|| rel.clone());
            }
            let stem = Path::new(rel)
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            mod_to_path.entry(stem).or_insert_with(|| rel.clone());
        }

        let mut nodes: Vec<Value> = Vec::new();
        let mut imp_edges: Vec<Value> = Vec::new();
        let mut test_edges: Vec<Value> = Vec::new();
        let mut cfg_edges: Vec<Value> = Vec::new();
        let mut seen: HashSet<(String, String, &'static str)> = HashSet::new();

        for rel in &all_paths {
            let content = &files_content[rel];
            let ntype = node_type_for(rel);
            let node_id = format!("{gitlab_project_id}:file:{rel}");
            let fname = Path::new(rel)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(rel)
                .to_string();

            let mut symbols: Vec<String> = Vec::new();
            let mut raw_targets: Vec<String> = Vec::new();

            if rel.ends_with(".py") {
                for cap in self.py_sym_re.captures_iter(content).take(25) {
                    symbols.push(cap[1].to_string());
                }
                for cap in self.py_from_re.captures_iter(content) {
                    let module = cap[1].trim_start_matches('.').to_string();
                    if !module.is_empty() {
                        raw_targets.push(module.clone());
                        for item in cap[2].split(',') {
                            let clean = item.split_whitespace().next().unwrap_or("");
                            if !clean.is_empty() && clean != "*" {
                                raw_targets.push(format!("{module}.{clean}"));
                            }
                        }
                    }
                }
                for cap in self.py_imp_re.captures_iter(content) {
                    raw_targets.push(cap[1].to_string());
                }
            } else if rel.ends_with(".go") {
                for cap in self.go_imp_re.captures_iter(content) {
                    let imp = cap[1].trim();
                    if let Some(last) = imp.rsplit('/').next() {
                        if !last.is_empty() {
                            raw_targets.push(last.to_string());
                        }
                    }
                }
            } else if rel.ends_with(".rs") {
                for cap in self.rs_use_re.captures_iter(content) {
                    raw_targets.push(cap[1].to_string());
                }
            } else if rel.ends_with(".ts")
                || rel.ends_with(".tsx")
                || rel.ends_with(".js")
                || rel.ends_with(".jsx")
            {
                let parent = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));
                for cap in self.js_imp_re.captures_iter(content) {
                    let m = &cap[1];
                    if m.starts_with('.') {
                        raw_targets.push(parent.join(m).to_string_lossy().replace('\\', "/"));
                    } else if let Some(rest) = m.strip_prefix("@/") {
                        raw_targets.push(format!("src/{rest}"));
                    }
                }
            } else if ntype == "config" {
                for other in &all_paths {
                    if other == rel {
                        continue;
                    }
                    let stem = Path::new(other)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if stem.len() >= 4
                        && (content.contains(other.as_str())
                            || content.contains(&format!("{stem}.py"))
                            || content.contains(&format!("{stem}:")))
                    {
                        raw_targets.push(other.clone());
                    }
                }
            }

            nodes.push(json!({
                "id": node_id,
                "node_type": ntype,
                "name": fname,
                "path": rel,
                "symbols": symbols,
                "lines": content.lines().count()
            }));

            let edge_kind = if ntype == "test" {
                "tests"
            } else if ntype == "config" {
                "configures"
            } else {
                "imports"
            };

            for tref in raw_targets {
                let mut resolved: Option<String> = None;
                if path_set.contains(&tref) {
                    resolved = Some(tref.clone());
                } else if let Some(p) = mod_to_path.get(&tref) {
                    resolved = Some(p.clone());
                } else {
                    let mut parts: Vec<&str> = tref.split('.').collect();
                    while parts.len() > 1 {
                        parts.pop();
                        let cand = parts.join(".");
                        if let Some(p) = mod_to_path.get(&cand) {
                            resolved = Some(p.clone());
                            break;
                        }
                    }
                }
                if let Some(target_path) = resolved {
                    if target_path != *rel {
                        let tgt_id = format!("{gitlab_project_id}:file:{target_path}");
                        if seen.insert((node_id.clone(), tgt_id.clone(), edge_kind)) {
                            let e =
                                json!({"source_id": node_id, "target_id": tgt_id, "weight": 1.0});
                            match edge_kind {
                                "tests" => test_edges.push(e),
                                "configures" => cfg_edges.push(e),
                                _ => imp_edges.push(e),
                            }
                        }
                    }
                }
            }

            // Heuristic: test_foo.py -> foo.py
            if ntype == "test" {
                let stem = Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim_start_matches("test_")
                    .trim_end_matches("_test");
                if stem.len() >= 3 {
                    for other in &all_paths {
                        if !is_test_file(other)
                            && Path::new(other).file_stem().and_then(|s| s.to_str()) == Some(stem)
                        {
                            let tgt_id = format!("{gitlab_project_id}:file:{other}");
                            if seen.insert((node_id.clone(), tgt_id.clone(), "tests")) {
                                test_edges.push(json!({"source_id": node_id, "target_id": tgt_id, "weight": 0.9}));
                            }
                        }
                    }
                }
            }
        }

        let total_edges = imp_edges.len() + test_edges.len() + cfg_edges.len();
        self.ensure_indexes().await;

        let mut stmts: Vec<(&str, Value)> = vec![
            (
                "MATCH (n:CodeNode {gitlab_project_id: $pid}) DETACH DELETE n",
                json!({"pid": gitlab_project_id}),
            ),
            (
                "UNWIND $nodes AS item MERGE (n:CodeNode {node_id: item.id}) SET n.gitlab_project_id=$pid, n.node_type=item.node_type, n.name=item.name, n.path=item.path, n.symbols=item.symbols, n.lines=item.lines",
                json!({"pid": gitlab_project_id, "nodes": nodes}),
            ),
        ];
        if !imp_edges.is_empty() {
            stmts.push((
                "UNWIND $edges AS e MATCH (s:CodeNode {node_id: e.source_id}), (t:CodeNode {node_id: e.target_id}) MERGE (s)-[r:IMPORTS]->(t) SET r.weight=e.weight, r.gitlab_project_id=$pid",
                json!({"pid": gitlab_project_id, "edges": imp_edges}),
            ));
        }
        if !test_edges.is_empty() {
            stmts.push((
                "UNWIND $edges AS e MATCH (s:CodeNode {node_id: e.source_id}), (t:CodeNode {node_id: e.target_id}) MERGE (s)-[r:TESTS]->(t) SET r.weight=e.weight, r.gitlab_project_id=$pid",
                json!({"pid": gitlab_project_id, "edges": test_edges}),
            ));
        }
        if !cfg_edges.is_empty() {
            stmts.push((
                "UNWIND $edges AS e MATCH (s:CodeNode {node_id: e.source_id}), (t:CodeNode {node_id: e.target_id}) MERGE (s)-[r:CONFIGURES]->(t) SET r.weight=e.weight, r.gitlab_project_id=$pid",
                json!({"pid": gitlab_project_id, "edges": cfg_edges}),
            ));
        }
        // Re-link any existing DeliveryEvents to newly synced CodeNodes
        stmts.push((
            "MATCH (ev:DeliveryEvent {gitlab_project_id: $pid}) UNWIND ev.files AS fpath MATCH (n:CodeNode {gitlab_project_id: $pid, path: fpath}) FOREACH (_ IN CASE WHEN ev.kind = 'incident' THEN [1] ELSE [] END | MERGE (n)-[:CAUSED_INCIDENT {gitlab_project_id: $pid}]->(ev)) FOREACH (_ IN CASE WHEN ev.kind = 'ci_fix' THEN [1] ELSE [] END | MERGE (n)-[:FAILED_IN {gitlab_project_id: $pid}]->(ev))",
            json!({"pid": gitlab_project_id}),
        ));

        let synced = self.a100.neo4j_batch(stmts).await.is_ok();
        json!({
            "nodes": nodes.len(),
            "edges": total_edges,
            "neo4j_synced": synced
        })
    }

    pub async fn record_delivery_event(
        &self,
        gitlab_project_id: i64,
        event_id: &str,
        kind: &str,
        title: &str,
        summary: &str,
        files: &[String],
    ) -> bool {
        self.ensure_indexes().await;
        let rel = if kind == "incident" {
            "CAUSED_INCIDENT"
        } else {
            "FAILED_IN"
        };
        let cypher = format!(
            "MERGE (ev:DeliveryEvent {{event_id: $event_id}}) \
             SET ev.gitlab_project_id=$pid, ev.kind=$kind, ev.title=$title, ev.summary=$summary, ev.files=$files \
             WITH ev UNWIND CASE WHEN size($files)=0 THEN [null] ELSE $files END AS fpath \
             WITH ev, fpath WHERE fpath IS NOT NULL \
             MERGE (n:CodeNode {{node_id: toString($pid) + ':file:' + fpath}}) \
             ON CREATE SET n.gitlab_project_id=$pid, n.path=fpath, n.name=fpath, n.node_type='file' \
             MERGE (n)-[:{rel} {{gitlab_project_id: $pid}}]->(ev)"
        );
        self.a100
            .neo4j_cypher(
                &cypher,
                json!({
                    "event_id": event_id,
                    "pid": gitlab_project_id,
                    "kind": kind,
                    "title": title.chars().take(160).collect::<String>(),
                    "summary": summary.chars().take(500).collect::<String>(),
                    "files": files.iter().take(30).cloned().collect::<Vec<_>>()
                }),
            )
            .await
            .is_ok()
    }

    pub async fn blast_radius(&self, gitlab_project_id: i64, changed_paths: &[String]) -> Value {
        if changed_paths.is_empty() {
            return json!({
                "backend": "neo4j",
            "method":"heuristic_imports_and_test_names",
                "seed_paths": [],
                "affected_files": [],
                "related_tests": [],
                "related_incidents": []
            });
        }
        let rev = self
            .a100
            .neo4j_cypher(
                "MATCH (seed:CodeNode {gitlab_project_id: $pid}) WHERE seed.path IN $paths \
                 MATCH p = (impacted:CodeNode {gitlab_project_id: $pid})-[:IMPORTS|TESTS|CONFIGURES*1..3]->(seed) \
                 WHERE NOT impacted.path IN $paths \
                 RETURN impacted.node_id AS id, impacted.node_type AS node_type, impacted.name AS name, impacted.path AS path, min(length(p)) AS depth \
                 ORDER BY depth ASC, path ASC LIMIT 50",
                json!({"pid": gitlab_project_id, "paths": changed_paths}),
            )
            .await
            .unwrap_or_default();

        let incs = self
            .a100
            .neo4j_cypher(
                "MATCH (seed:CodeNode {gitlab_project_id: $pid}) WHERE seed.path IN $paths \
                 OPTIONAL MATCH (seed)<-[:IMPORTS*0..1]-(neighbor:CodeNode {gitlab_project_id: $pid}) \
                 WITH collect(DISTINCT seed) + collect(DISTINCT neighbor) AS scope \
                 UNWIND scope AS n \
                 MATCH (n)-[r:CAUSED_INCIDENT|FAILED_IN]->(ev:DeliveryEvent {gitlab_project_id: $pid}) \
                 RETURN DISTINCT ev.event_id AS id, ev.kind AS node_type, ev.title AS name, ev.summary AS summary, type(r) AS edge_type, n.path AS file_path \
                 LIMIT 20",
                json!({"pid": gitlab_project_id, "paths": changed_paths}),
            )
            .await
            .unwrap_or_default();

        let affected_files: Vec<Value> = rev
            .iter()
            .filter(|r| r["node_type"].as_str() != Some("test"))
            .cloned()
            .collect();
        let related_tests: Vec<Value> = rev
            .iter()
            .filter(|r| r["node_type"].as_str() == Some("test"))
            .cloned()
            .collect();

        json!({
            "backend": "neo4j",
            "method":"heuristic_imports_and_test_names",
            "seed_paths": changed_paths,
            "affected_files": affected_files,
            "related_tests": related_tests,
            "related_incidents": incs
        })
    }

    pub async fn overview(&self, gitlab_project_id: Option<i64>) -> Value {
        let (code_where, ev_where, rel_where, params) = match gitlab_project_id {
            Some(pid) => (
                "WHERE n.gitlab_project_id = $pid",
                "WHERE e.gitlab_project_id = $pid",
                "WHERE r.gitlab_project_id = $pid",
                json!({"pid": pid}),
            ),
            None => ("", "", "", json!({})),
        };
        let count_q = format!(
            "OPTIONAL MATCH (n:CodeNode) {code_where} WITH count(DISTINCT n) AS code_nodes \
             OPTIONAL MATCH (e:DeliveryEvent) {ev_where} WITH code_nodes, count(DISTINCT e) AS event_nodes \
             OPTIONAL MATCH ()-[r]->() {rel_where} RETURN code_nodes, event_nodes, count(r) AS total_edges"
        );
        let nodes_q = format!(
            "MATCH (n) WHERE (n:CodeNode OR n:DeliveryEvent) {} \
             RETURN coalesce(n.node_id, n.event_id) AS id, n.gitlab_project_id AS gitlab_project_id, \
             coalesce(n.node_type, n.kind) AS node_type, coalesce(n.name, n.title) AS name, coalesce(n.path, '') AS path LIMIT 120",
            if gitlab_project_id.is_some() { "AND n.gitlab_project_id = $pid" } else { "" }
        );
        let edges_q = format!(
            "MATCH (s)-[r]->(t) WHERE (s:CodeNode OR s:DeliveryEvent) {} \
             RETURN coalesce(s.node_id, s.event_id) AS source_id, coalesce(t.node_id, t.event_id) AS target_id, \
             type(r) AS edge_type, coalesce(r.weight, 1.0) AS weight LIMIT 120",
            if gitlab_project_id.is_some() { "AND r.gitlab_project_id = $pid" } else { "" }
        );

        let (counts, nodes, edges) = tokio::join!(
            self.a100.neo4j_cypher(&count_q, params.clone()),
            self.a100.neo4j_cypher(&nodes_q, params.clone()),
            self.a100.neo4j_cypher(&edges_q, params),
        );
        let c = counts
            .ok()
            .and_then(|v| v.into_iter().next())
            .unwrap_or_else(|| json!({}));
        let code_nodes = c["code_nodes"].as_i64().unwrap_or(0);
        let event_nodes = c["event_nodes"].as_i64().unwrap_or(0);
        json!({
            "backend": "neo4j",
            "method":"heuristic_imports_and_test_names",
            "total_nodes": code_nodes + event_nodes,
            "code_nodes": code_nodes,
            "event_nodes": event_nodes,
            "total_edges": c["total_edges"].as_i64().unwrap_or(0),
            "nodes": nodes.unwrap_or_default(),
            "edges": edges.unwrap_or_default()
        })
    }
}
