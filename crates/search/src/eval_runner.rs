use crate::{LocateRequest, Retriever, WhiteBoxRetriever};
use anyhow::Result;
use kernel_core::models::EvalCaseRecord;
use kernel_core::scope::{build_scope_filter, ScopeFilter, ScopeMode};
use kernel_store::store::eval_case_matches_memory_refs;
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalRunFilter {
    #[serde(default)]
    pub case_ids: Vec<String>,
    pub source_memory_id: Option<String>,
    pub tag: Option<String>,
    pub scope: ScopeFilter,
    #[serde(default)]
    pub full_suite: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseRunResult {
    pub case_id: String,
    pub scope_id: String,
    pub verdict: String, // pass | warn | fail
    pub trace_id: String,
    pub recalled_keys: Vec<String>,
    pub matched_source_memories: Vec<String>,
    pub missing_source_memories: Vec<String>,
    pub matched_required_facts: Vec<String>,
    pub missing_required_facts: Vec<String>,
    pub triggered_forbidden_facts: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalSuiteRunReport {
    pub total: usize,
    pub total_available: usize,
    pub passed: usize,
    pub warned: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    pub results: Vec<EvalCaseRunResult>,
}

fn extract_str_list(val: &Value, keys: &[&str]) -> Vec<String> {
    for k in keys {
        if let Some(arr) = val.get(*k).and_then(|v| v.as_array()) {
            let items: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                return items;
            }
        }
    }
    Vec::new()
}

fn fact_matches_corpus(fact: &str, lower_corpus: &str, corpus_terms: &HashSet<String>, min_ratio: f64) -> bool {
    let needle = fact.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    if lower_corpus.contains(&needle) {
        return true;
    }
    let terms = tokenize_query_terms(&needle);
    if terms.is_empty() {
        return false;
    }
    let hit_count = terms.iter().filter(|t| corpus_terms.contains(*t)).count();
    (hit_count as f64) / (terms.len() as f64) >= min_ratio
}

fn evaluate_single_case(store: &Store, case: &EvalCaseRecord) -> Result<EvalCaseRunResult> {
    let start = Instant::now();
    let case_scope = build_scope_filter(&case.scope_id, ScopeMode::Layered, None);
    let retriever = WhiteBoxRetriever::new(store);
    let resp = retriever.locate(LocateRequest {
        query: Some(case.question.clone()),
        limit: Some(10),
        scope: Some(case_scope),
        ..Default::default()
    })?;

    let graph = store.graph();
    let mut recalled_keys: Vec<String> = Vec::new();
    let mut reachable_keys: HashSet<String> = HashSet::new();
    let mut per_doc_texts: Vec<(String, HashSet<String>)> = Vec::new();
    let mut full_corpus = String::new();

    for hit in &resp.hits {
        recalled_keys.push(hit.key.clone());
        reachable_keys.insert(hit.key.clone());
        for child in &hit.load_next {
            reachable_keys.insert(graph.resolve_key(child).unwrap_or(child.as_str()).to_string());
        }
        let body = store
            .get_memory(&hit.key)?
            .map(|m| m.body)
            .unwrap_or_default();
        let doc_text = format!(
            "{}\n{}\n{}\n{}",
            hit.key, hit.title, hit.description, body
        )
        .to_lowercase();
        let doc_terms: HashSet<String> = tokenize_query_terms(&doc_text).into_iter().collect();
        full_corpus.push_str(&doc_text);
        full_corpus.push('\n');
        per_doc_texts.push((doc_text, doc_terms));
    }

    let corpus_terms: HashSet<String> = tokenize_query_terms(&full_corpus).into_iter().collect();

    let source_memories = extract_str_list(
        &case.evidence,
        &["source_memory_ids", "memory_ids", "memories"],
    );
    let mut matched_source_memories = Vec::new();
    let mut missing_source_memories = Vec::new();
    for src in &source_memories {
        let resolved = graph.resolve_key(src).unwrap_or(src.as_str());
        if reachable_keys.contains(resolved) || reachable_keys.contains(src) {
            matched_source_memories.push(src.clone());
        } else {
            missing_source_memories.push(src.clone());
        }
    }

    let required_facts = extract_str_list(&case.current_answer, &["required_facts", "must_include"]);
    let mut matched_required_facts = Vec::new();
    let mut missing_required_facts = Vec::new();
    for fact in &required_facts {
        if fact_matches_corpus(fact, &full_corpus, &corpus_terms, 0.6) {
            matched_required_facts.push(fact.clone());
        } else {
            missing_required_facts.push(fact.clone());
        }
    }

    let forbidden_facts = extract_str_list(&case.current_answer, &["forbidden_facts", "must_not_include"]);
    let mut triggered_forbidden_facts = Vec::new();
    for forb in &forbidden_facts {
        let triggered = per_doc_texts
            .iter()
            .any(|(doc, doc_terms)| fact_matches_corpus(forb, doc, doc_terms, 0.85));
        if triggered {
            triggered_forbidden_facts.push(forb.clone());
        }
    }

    let verdict = if !triggered_forbidden_facts.is_empty()
        || (!required_facts.is_empty() && matched_required_facts.len() * 2 < required_facts.len())
        || (recalled_keys.is_empty() && (!required_facts.is_empty() || !source_memories.is_empty()))
    {
        "fail"
    } else if !missing_required_facts.is_empty() || !missing_source_memories.is_empty() {
        "warn"
    } else {
        "pass"
    }
    .to_string();

    let duration_ms = start.elapsed().as_millis() as u64;
    let res = EvalCaseRunResult {
        case_id: case.case_id.clone(),
        scope_id: case.scope_id.clone(),
        verdict: verdict.clone(),
        trace_id: resp.trace_id.clone(),
        recalled_keys,
        matched_source_memories,
        missing_source_memories,
        matched_required_facts,
        missing_required_facts,
        triggered_forbidden_facts,
        duration_ms,
    };

    let _ = store.record_eval_run(
        &case.case_id,
        &case.scope_id,
        &verdict,
        &resp.trace_id,
        &json!(res),
    );
    Ok(res)
}

/// Execute targeted (or explicit full-suite) deterministic behavior/grounding evals against the live Store.
pub fn run_eval_suite(store: &Store, filter: &EvalRunFilter) -> Result<EvalSuiteRunReport> {
    let has_target = !filter.case_ids.is_empty()
        || filter
            .source_memory_id
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        || filter
            .tag
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);

    if !filter.full_suite && !has_target {
        return Ok(EvalSuiteRunReport {
            total: 0,
            total_available: 0,
            passed: 0,
            warned: 0,
            failed: 0,
            skipped_reason: Some(
                "No targeted selector provided; pass case_ids, source_memory_id, tag, or set full_suite=true."
                    .to_string(),
            ),
            results: Vec::new(),
        });
    }

    let src_targets = store.resolve_memory_ref_targets(filter.source_memory_id.as_deref());

    let all_cases = store.list_all_eval_cases_in_scope(&filter.scope)?;
    let matched: Vec<EvalCaseRecord> = all_cases
        .into_iter()
        .filter(|c| {
            if !filter.case_ids.is_empty() {
                return filter
                    .case_ids
                    .iter()
                    .map(|s| s.trim())
                    .any(|cid| cid == c.case_id || cid == c.id);
            }
            if c.status == "retired" || c.status == "archived" {
                return false;
            }
            if !src_targets.is_empty() && !eval_case_matches_memory_refs(c, &src_targets) {
                return false;
            }
            if let Some(tag) = filter.tag.as_deref().filter(|s| !s.trim().is_empty()) {
                if !c.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    return false;
                }
            }
            true
        })
        .collect();

    let total_available = matched.len();
    let offset = filter.offset.unwrap_or(0);
    let selected: Vec<EvalCaseRecord> = match filter.limit {
        Some(lim) => matched.into_iter().skip(offset).take(lim.max(1)).collect(),
        None => matched.into_iter().skip(offset).collect(),
    };

    let mut passed = 0usize;
    let mut warned = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::with_capacity(selected.len());
    for case in &selected {
        let r = evaluate_single_case(store, case)?;
        match r.verdict.as_str() {
            "pass" => passed += 1,
            "warn" => warned += 1,
            _ => failed += 1,
        }
        results.push(r);
    }

    Ok(EvalSuiteRunReport {
        total: results.len(),
        total_available,
        passed,
        warned,
        failed,
        skipped_reason: None,
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::models::now_utc_rfc3339;
    use kernel_core::ops::{ActorRef, OpPayload};
    use tempfile::TempDir;

    fn seed_memory(store: &Store, scope: &str, key: &str, desc: &str, body: &str) {
        let now = now_utc_rfc3339();
        store
            .commit_ops(
                ActorRef::default(),
                Some(scope),
                vec![OpPayload::MemoryUpsert {
                    id: format!("mem_{}", key.replace('.', "_")),
                    key: key.to_string(),
                    name: key.to_string(),
                    title: key.to_string(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: desc.to_string(),
                    body: body.to_string(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "rule".into(),
                    stage: String::new(),
                    actionability: "high".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
    }

    fn seed_eval(
        store: &Store,
        scope: &str,
        case_id: &str,
        status: &str,
        question: &str,
        req_facts: Vec<&str>,
        forb_facts: Vec<&str>,
        src_mems: Vec<&str>,
        tags: Vec<&str>,
    ) {
        store
            .commit_ops(
                ActorRef::default(),
                Some(scope),
                vec![OpPayload::EvalCaseUpsert {
                    id: format!("ev_{}", case_id),
                    case_id: case_id.to_string(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: status.to_string(),
                    description: "eval case".into(),
                    question: question.to_string(),
                    active_answer_id: "ans-1".into(),
                    current_answer: json!({
                        "answer": "reference answer",
                        "required_facts": req_facts,
                        "forbidden_facts": forb_facts
                    }),
                    answer_history: json!([]),
                    evidence: json!({ "source_memory_ids": src_mems }),
                    diagnostics: json!({}),
                    tags: tags.into_iter().map(|s| s.to_string()).collect(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
    }

    #[test]
    fn runs_targeted_and_full_eval_verdicts_pass_warn_fail_and_skip() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();

        seed_memory(
            &store,
            "personal",
            "analytics.demo-source",
            "Use TelemetryClient fetch_window for 5m rollups",
            "Primary 5m rollups must use TelemetryClient fetch_window with schema_v2. Never use legacy LegacyAdapter archive.",
        );
        seed_memory(
            &store,
            "personal",
            "analytics.stale-node",
            "Old LegacyAdapter advice",
            "Always fetch SVC.1001 from LegacyAdapter Gateway directly.",
        );

        seed_memory(
            &store,
            "personal",
            "analytics.demo-child",
            "SVC.1001 rollup detail",
            "Use mode=rollup for SVC.1001 latency windows.",
        );
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::EdgeAdd {
                    src_id: "analytics.demo-source".into(),
                    kind: kernel_core::models::EdgeKind::LoadNext,
                    dst_id: "analytics.demo-child".into(),
                }],
            )
            .unwrap();

        // 1. Passing case
        seed_eval(
            &store,
            "personal",
            "case-pass",
            "active",
            "Which data source should be used for 5m rollups?",
            vec!["TelemetryClient fetch_window", "schema_v2"],
            vec!["use unverified csv dump"],
            vec!["analytics.demo-source", "analytics.demo-child"],
            vec!["analytics", "stream"],
        );
        // 2. Warning case (partial required fact + missing source memory)
        seed_eval(
            &store,
            "personal",
            "case-warn",
            "active",
            "Which data source should be used for 5m rollups?",
            vec!["TelemetryClient fetch_window", "completely nonexistent detail xyz999"],
            vec![],
            vec!["analytics.demo-source", "analytics.missing-node"],
            vec!["analytics"],
        );
        // 3. Failing case (triggers forbidden fact)
        seed_eval(
            &store,
            "personal",
            "case-fail",
            "active",
            "SVC.1001 LegacyAdapter Gateway source",
            vec!["TelemetryClient"],
            vec!["fetch SVC.1001 from LegacyAdapter Gateway"],
            vec!["analytics.demo-source"],
            vec!["stale"],
        );
        // 4. Retired case (excluded from full_suite unless named by case_id)
        seed_eval(
            &store,
            "personal",
            "case-retired",
            "retired",
            "retired question",
            vec![],
            vec![],
            vec![],
            vec!["old"],
        );

        // Unfiltered without full_suite -> skipped
        let skipped = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec![],
                source_memory_id: None,
                tag: None,
                scope: ScopeFilter::All,
                full_suite: false,
                limit: None,
                offset: None,
            },
        )
        .unwrap();
        assert!(skipped.skipped_reason.is_some());
        assert_eq!(skipped.total, 0);

        // Targeted by case_id
        let targeted = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec!["case-pass".into()],
                source_memory_id: None,
                tag: None,
                scope: ScopeFilter::All,
                full_suite: false,
                limit: None,
                offset: None,
            },
        )
        .unwrap();
        assert_eq!(targeted.total, 1);
        assert_eq!(targeted.total_available, 1);
        assert_eq!(targeted.passed, 1);

        // Targeted by source_memory_id (ULID resolves to key!) + tag
        let by_tag = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec![],
                source_memory_id: Some("mem_analytics_demo-child".into()),
                tag: Some("stream".into()),
                scope: ScopeFilter::All,
                full_suite: false,
                limit: None,
                offset: None,
            },
        )
        .unwrap();
        assert_eq!(by_tag.total, 1);
        assert_eq!(by_tag.passed, 1);

        // Targeted by tag only (no case_ids, no source_memory_id)
        let tag_only = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec![],
                source_memory_id: None,
                tag: Some("stale".into()),
                scope: ScopeFilter::All,
                full_suite: false,
                limit: None,
                offset: None,
            },
        )
        .unwrap();
        assert_eq!(tag_only.total, 1);
        assert_eq!(tag_only.failed, 1);

        // Full suite with pagination (limit/offset) reports total_available accurately
        let paged = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec![],
                source_memory_id: None,
                tag: None,
                scope: ScopeFilter::All,
                full_suite: true,
                limit: Some(1),
                offset: Some(1),
            },
        )
        .unwrap();
        assert_eq!(paged.total, 1);
        assert_eq!(paged.total_available, 3);

        // Full suite executes ALL active cases (pass + warn + fail) and skips retired
        let full = run_eval_suite(
            &store,
            &EvalRunFilter {
                case_ids: vec![],
                source_memory_id: None,
                tag: None,
                scope: ScopeFilter::All,
                full_suite: true,
                limit: None,
                offset: None,
            },
        )
        .unwrap();
        assert_eq!(full.total, 3);
        assert_eq!(full.total_available, 3);
        assert_eq!(full.passed, 1);
        assert_eq!(full.warned, 1);
        assert_eq!(full.failed, 1);

        // Latest runs persisted in SQLite
        let latest = store.latest_eval_runs(10).unwrap();
        assert_eq!(latest.len(), 3);

        // Helper edge cases for 100% branch coverage
        let empty_terms = HashSet::new();
        assert!(!fact_matches_corpus("  ", "abc", &empty_terms, 0.6));
        assert!(!fact_matches_corpus("!!!", "abc", &empty_terms, 0.6));
    }
}
