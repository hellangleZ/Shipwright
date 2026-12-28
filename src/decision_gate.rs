use std::sync::Arc;

use serde_json::{json, Value};

use crate::a100::A100Gateway;
use crate::db::Database;

pub struct DecisionGateService {
    db: Arc<Database>,
    a100: Arc<A100Gateway>,
}

impl DecisionGateService {
    pub fn new(db: Arc<Database>, a100: Arc<A100Gateway>) -> Self {
        Self { db, a100 }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_change_risk(
        &self,
        project_path: &str,
        environment: &str,
        git_ref: &str,
        commit_sha: &str,
        changed_files: &[String],
        diff_excerpt: &str,
        ci_status: &str,
        graph_impact: &Value,
        similar_incidents: &[Value],
    ) -> Value {
        let Ok(policy) = self.db.get_policy().await else {
            return json!({"blocked":true,"verdict":"blocked","requires_approval":true,"reasons":[crate::language::t("无法加载审批策略","Approval policy unavailable")]});
        };
        let affected_cnt = graph_impact["affected_files"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let test_cnt = graph_impact["related_tests"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        let graph_incs = graph_impact["related_incidents"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut seen_inc = std::collections::HashSet::new();
        let mut all_incidents = Vec::new();
        for inc in similar_incidents.iter().cloned().chain(graph_incs) {
            let key = inc["memory_id"]
                .as_str()
                .or_else(|| inc["id"].as_str())
                .or_else(|| inc["title"].as_str())
                .or_else(|| inc["name"].as_str())
                .unwrap_or("")
                .to_string();
            if !key.is_empty() && seen_inc.insert(key) {
                all_incidents.push(inc);
            }
        }

        let inc_lines: Vec<String> = all_incidents
            .iter()
            .take(5)
            .map(|inc| {
                let title = inc["title"]
                    .as_str()
                    .or_else(|| inc["name"].as_str())
                    .unwrap_or("Incident");
                let detail = inc["summary"]
                    .as_str()
                    .or_else(|| inc["root_cause"].as_str())
                    .unwrap_or("");
                format!(
                    "- {title}: {}",
                    detail.chars().take(160).collect::<String>()
                )
            })
            .collect();

        let files_str = if changed_files.is_empty() {
            "(none)".to_string()
        } else {
            changed_files
                .iter()
                .take(40)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        let state = format!(
            "Project: {project_path}\nTarget environment: {environment}\nRef: {git_ref} (commit {})\n\
             CI pipeline status: {ci_status}\nChanged files ({}): {files_str}\n\
             Neo4j dependency blast radius: {affected_cnt} downstream caller files, {test_cnt} related tests\n\
             Historical incidents linked to these files ({}):\n{}\n\nDiff excerpt:\n{}",
            commit_sha.chars().take(12).collect::<String>(),
            changed_files.len(),
            all_incidents.len(),
            if inc_lines.is_empty() {
                "- None".to_string()
            } else {
                inc_lines.join("\n")
            },
            diff_excerpt.chars().take(5000).collect::<String>()
        );

        let questions = json!({
            "data_loss_risk": {
                "type": "choice",
                "instructions": "Risk of data loss, schema corruption, or irreversible state change?",
                "criteria": {
                    "low": "Read-only, UI, tests, or backward-compatible logic",
                    "medium": "Writes data or modifies business logic",
                    "high": "DB migrations, destructive deletes, or storage format changes"
                }
            },
            "security_risk": {
                "type": "choice",
                "instructions": "Risk of auth bypass, secret leak, injection, or privilege escalation?",
                "criteria": {
                    "low": "No security-sensitive surfaces touched",
                    "medium": "Touches API endpoints, input parsing, or dependencies",
                    "high": "Touches auth, RBAC, secrets, cryptography, or unsafe execution"
                }
            },
            "blast_radius": {
                "type": "choice",
                "instructions": "Operational blast radius if this change has a bug?",
                "criteria": {
                    "small": "Isolated module or preview-only impact",
                    "moderate": "Shared service or multiple downstream callers",
                    "wide": "Core runtime, infra, database, or production-wide outage risk"
                }
            },
            "rollback_difficulty": {
                "type": "choice",
                "instructions": "How difficult is it to safely roll back this deployment?",
                "criteria": {
                    "easy": "Stateless code rollback restores prior behavior immediately",
                    "moderate": "Requires config or cache coordination",
                    "hard": "Schema/data migration or irreversible side effects"
                }
            },
            "needs_human_approval": {
                "type": "noul",
                "instructions": "Should a human engineer explicitly approve this change before deploying to the target environment?"
            },
            "auto_deploy_safe": {
                "type": "noul",
                "instructions": "Is this change safe for automatic deployment without manual approval given its CI status, blast radius, and incident history?"
            }
        });

        let (source, gpu_ms, answers) = match self.a100.decide(&state, questions).await {
            Ok(resp) => (
                self.a100.decision_model().to_string(),
                resp["ms"].clone(),
                resp["answers"].clone(),
            ),
            Err(e) => (format!("fallback:{e}"), Value::Null, json!({})),
        };

        let needs_human_p = answers["needs_human_approval"]["noul"]
            .as_f64()
            .unwrap_or(0.75);
        let auto_safe_p = answers["auto_deploy_safe"]["noul"].as_f64().unwrap_or(0.25);
        let data_risk = answers["data_loss_risk"]["choice"]
            .as_str()
            .unwrap_or("medium");
        let sec_risk = answers["security_risk"]["choice"]
            .as_str()
            .unwrap_or("medium");
        let blast = answers["blast_radius"]["choice"]
            .as_str()
            .unwrap_or("moderate");
        let rollback_diff = answers["rollback_difficulty"]["choice"]
            .as_str()
            .unwrap_or("easy");

        let mut reasons: Vec<String> = Vec::new();
        let mut verdict = "auto_approved";

        if policy.block_on_failed_ci && matches!(ci_status, "failed" | "canceled") {
            verdict = "blocked";
            reasons.push(crate::localized!(
                "流水线状态为 {ci_status}，策略禁止发布",
                "CI pipeline status is '{ci_status}' (hard guardrail)"
            ));
        }
        if sec_risk == "high" {
            reasons.push(
                crate::language::t("安全风险高", "Decision service flagged HIGH security risk")
                    .to_string(),
            );
        }
        if data_risk == "high" {
            reasons.push(
                crate::language::t(
                    "数据丢失风险高",
                    "Decision service flagged HIGH data-loss risk",
                )
                .to_string(),
            );
        }
        if blast == "wide" {
            reasons.push(
                crate::language::t(
                    "变更影响范围广",
                    "Decision service flagged WIDE operational blast radius",
                )
                .to_string(),
            );
        }
        if rollback_diff == "hard" {
            reasons.push(
                crate::language::t(
                    "回滚难度高",
                    "Decision service flagged HARD rollback complexity",
                )
                .to_string(),
            );
        }
        if !all_incidents.is_empty() {
            reasons.push(crate::localized!(
                "变更文件涉及 {} 个历史故障",
                "{} historical incident(s) linked to touched files",
                all_incidents.len()
            ));
        }

        if verdict != "blocked" {
            if environment == "production" && policy.require_prod_approval {
                verdict = "requires_approval";
                reasons.push(
                    crate::language::t(
                        "生产环境策略要求人工审批",
                        "Production policy requires human sign-off",
                    )
                    .to_string(),
                );
            } else if needs_human_p >= policy.human_approval_threshold
                || auto_safe_p < policy.auto_deploy_min_confidence
                || sec_risk == "high"
                || data_risk == "high"
                || !all_incidents.is_empty()
            {
                verdict = "requires_approval";
                if needs_human_p >= policy.human_approval_threshold {
                    reasons.push(crate::localized!(
                        "需要人工审批的概率 {needs_human_p:.2} 达到阈值 {:.2}",
                        "Decision service needs_human={needs_human_p:.2} >= threshold {:.2}",
                        policy.human_approval_threshold
                    ));
                }
                if auto_safe_p < policy.auto_deploy_min_confidence {
                    reasons.push(crate::localized!(
                        "自动部署安全概率 {auto_safe_p:.2} 低于阈值 {:.2}",
                        "Decision service auto_deploy_safe={auto_safe_p:.2} < threshold {:.2}",
                        policy.auto_deploy_min_confidence
                    ));
                }
            } else {
                reasons.push(crate::localized!("评估为低风险，自动部署安全概率 {auto_safe_p:.2}，需要人工审批的概率 {needs_human_p:.2}","Low risk verified by Decision service (auto_deploy_safe={auto_safe_p:.2}, needs_human={needs_human_p:.2})"
                ));
            }
        }

        let overall_risk = if verdict == "blocked" {
            "critical"
        } else if sec_risk == "high"
            || data_risk == "high"
            || blast == "wide"
            || needs_human_p >= 0.75
        {
            "high"
        } else if verdict == "requires_approval" || sec_risk == "medium" || data_risk == "medium" {
            "medium"
        } else {
            "low"
        };

        json!({
            "source": source,
            "gpu_ms": gpu_ms,
            "verdict": verdict,
            "overall_risk": overall_risk,
            "requires_approval": verdict != "auto_approved",
            "blocked": verdict == "blocked",
            "needs_human_probability": (needs_human_p * 10000.0).round() / 10000.0,
            "auto_deploy_safe_probability": (auto_safe_p * 10000.0).round() / 10000.0,
            "dimensions": {
                "data_loss_risk": answers.get("data_loss_risk").cloned().unwrap_or_else(|| json!({"choice": data_risk})),
                "security_risk": answers.get("security_risk").cloned().unwrap_or_else(|| json!({"choice": sec_risk})),
                "blast_radius": answers.get("blast_radius").cloned().unwrap_or_else(|| json!({"choice": blast})),
                "rollback_difficulty": answers.get("rollback_difficulty").cloned().unwrap_or_else(|| json!({"choice": rollback_diff})),
            },
            "reasons": reasons,
            "incident_evidence_count": all_incidents.len(),
            "changed_files": changed_files
        })
    }

    pub async fn triage_ci_failure(
        &self,
        project_path: &str,
        job_name: &str,
        git_ref: &str,
        trace_tail: &str,
        similar_failures: &[Value],
    ) -> Value {
        let prior: String = if similar_failures.is_empty() {
            "- None".to_string()
        } else {
            similar_failures
                .iter()
                .take(3)
                .map(|s| {
                    format!(
                        "- {}: {}",
                        s["title"].as_str().unwrap_or("Past fix"),
                        s["root_cause"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let tail_cut: String = trace_tail
            .chars()
            .rev()
            .take(6000)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let state = format!(
            "Project: {project_path}\nJob: {job_name}\nBranch: {git_ref}\n\
             Similar past CI fixes in memory:\n{prior}\n\nJob failure log tail:\n{tail_cut}"
        );
        let questions = json!({
            "category": {
                "type": "choice",
                "instructions": "What is the root category of this CI job failure?",
                "criteria": {
                    "infra_flake": "Transient network timeout, runner disconnect, DNS glitch, or rate limit",
                    "code_regression": "AssertionError, syntax/type/runtime bug, failing unit or integration test",
                    "dependency_break": "Missing package, incompatible library version, or build tool error",
                    "env_misconfig": "Missing secret, expired token, permission denied, or invalid CI YAML"
                }
            },
            "should_auto_retry": {
                "type": "noul",
                "instructions": "Is this likely a transient flake that should simply be retried without changing code?"
            },
            "should_auto_heal": {
                "type": "noul",
                "instructions": "Can an automated coding agent fix this by editing repository source or test files?"
            }
        });

        match self.a100.decide(&state, questions).await {
            Ok(resp) => {
                let ans = &resp["answers"];
                let cat = ans["category"]["choice"].as_str().unwrap_or("unknown");
                let conf = ans["category"]["confidence"].as_f64().unwrap_or(0.5);
                let retry_p = ans["should_auto_retry"]["noul"].as_f64().unwrap_or(0.1);
                let heal_p = ans["should_auto_heal"]["noul"].as_f64().unwrap_or(0.0);
                let action = if cat == "infra_flake" && retry_p >= 0.7 {
                    "retry_job"
                } else if matches!(cat, "code_regression" | "dependency_break") && heal_p >= 0.45 {
                    "auto_heal"
                } else {
                    "manual_triage"
                };
                json!({
                    "source": self.a100.decision_model(),
                    "gpu_ms": resp["ms"],
                    "category": cat,
                    "category_confidence": (conf * 10000.0).round() / 10000.0,
                    "should_auto_retry": (retry_p * 10000.0).round() / 10000.0,
                    "should_auto_heal": (heal_p * 10000.0).round() / 10000.0,
                    "recommended_action": action
                })
            }
            Err(e) => json!({
                "source": format!("fallback:{e}"),
                "category": "unknown",
                "category_confidence": 0.0,
                "should_auto_retry": 0.1,
                "should_auto_heal": 0.0,
                "recommended_action": "manual_triage"
            }),
        }
    }
}
