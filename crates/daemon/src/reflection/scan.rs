use super::stale::{build_stale_feedback_proposal_op, extract_stale_trace_target_keys};
use crate::state::AppState;
use anyhow::Result;
use chrono::Utc;
use kernel_core::models::{
    assess_freshness, compute_revision, new_ulid, now_utc_rfc3339, RecallTraceRecord,
    ReflectionProposal,
};
use kernel_core::ops::ActorRef;
use kernel_core::scope::ScopeFilter;
use kernel_search::{CrossEntityHit, LocateRequest, Retriever, WhiteBoxRetriever};
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::MonotonicOp;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

struct ScanCollector<'a> {
    existing_sigs: HashSet<String>,
    ops: Vec<MonotonicOp>,
    created_ids: Vec<String>,
    now: &'a str,
}

fn propose_alias_for_missed_term(
    trace_id: &str,
    term: &str,
    target_key: String,
    evidence_count: usize,
    src_lrn_ids: Vec<String>,
    col: &mut ScanCollector<'_>,
) {
    let title = format!("Add alias '{}' to {}", term, target_key);
    let sig = format!("add_alias:{}:{}", target_key, title);
    if !col.existing_sigs.insert(sig) {
        return;
    }
    let id = format!("prp_{}", new_ulid());
    col.created_ids.push(id.clone());
    col.ops.push(MonotonicOp::ReflectionProposalUpsert {
        id,
        kind: "add_alias".into(),
        status: "pending".into(),
        title,
        rationale: format!(
            "Recall trace {} searched '{}' with 0 memory hits, while {} related learning/ref record(s) mention it and suggest '{}'.",
            trace_id, term, evidence_count, target_key
        ),
        target_memory_key: target_key,
        payload: json!({ "aliases": [term] }),
        source_trace_ids: vec![trace_id.to_string()],
        source_learning_ids: src_lrn_ids,
        source_turn_refs: Vec::new(),
        dream_run_id: None,
        timestamp: col.now.to_string(),
    });
}

fn propose_promote_for_missed_term(
    trace_id: &str,
    term: &str,
    top_ev: &CrossEntityHit,
    src_lrn_ids: Vec<String>,
    col: &mut ScanCollector<'_>,
) {
    let ascii_slug: String = term
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = ascii_slug.trim_matches('-');
    let suffix = if !trimmed.is_empty() {
        trimmed.to_string()
    } else if !top_ev.workstream_slug.is_empty() {
        top_ev.workstream_slug.clone()
    } else {
        format!("term-{}", &compute_revision(&[term])[..8])
    };
    let target_key = format!("workspace.promoted.{}", suffix);
    let title = format!("Promote '{}' evidence into {}", term, target_key);
    let sig = format!("promote_learning:{}:{}", target_key, title);
    if !col.existing_sigs.insert(sig) {
        return;
    }
    let id = format!("prp_{}", new_ulid());
    col.created_ids.push(id.clone());
    col.ops.push(MonotonicOp::ReflectionProposalUpsert {
        id,
        kind: "promote_learning".into(),
        status: "pending".into(),
        title,
        rationale: format!(
            "Recall trace {} missed '{}' in memories, but matched {} in {}.",
            trace_id, term, top_ev.title, top_ev.entity_type
        ),
        target_memory_key: target_key,
        payload: json!({
            "title": top_ev.title,
            "description": top_ev.snippet,
            "body": format!(
                "## Evidence\n\nPromoted from {} `{}` (`{}`):\n\n{}",
                top_ev.entity_type, top_ev.title, top_ev.workstream_slug, top_ev.snippet
            ),
            "aliases": [term],
        }),
        source_trace_ids: vec![trace_id.to_string()],
        source_learning_ids: src_lrn_ids,
        source_turn_refs: Vec::new(),
        dream_run_id: None,
        timestamp: col.now.to_string(),
    });
}

fn process_missed_term_evidence(
    state: &AppState,
    trace_id: &str,
    term: &str,
    related_evidence: &[CrossEntityHit],
    col: &mut ScanCollector<'_>,
) -> Result<()> {
    let mut suggested_target: Option<String> = None;
    let mut src_lrn_ids = Vec::new();
    for ev in related_evidence {
        if ev.entity_type == "learning" {
            src_lrn_ids.push(ev.subtitle.clone());
            let (lrns, _, _) = state.store.search_learnings(&kernel_store::LearningSearchFilter { query: Some(&ev.subtitle), status: None, learning_type: None, source_slug: None, limit: 1, offset: 0 }, &ScopeFilter::All)?;
            if let Some(l) = lrns.first() {
                if let Some(tgt) = l.suggested_targets.first() {
                    suggested_target = Some(tgt.clone());
                }
            }
        }
    }

    if let Some(target_key) = suggested_target {
        propose_alias_for_missed_term(
            trace_id,
            term,
            target_key,
            related_evidence.len(),
            src_lrn_ids,
            col,
        );
    } else {
        propose_promote_for_missed_term(trace_id, term, &related_evidence[0], src_lrn_ids, col);
    }
    Ok(())
}

fn scan_missed_trace_terms(
    state: &AppState,
    traces: &[RecallTraceRecord],
    retriever: &WhiteBoxRetriever<'_>,
    col: &mut ScanCollector<'_>,
) -> Result<()> {
    let mut seen_missed_terms = HashSet::new();
    for tr in traces {
        for step in &tr.steps {
            if step.get("kind").and_then(|x| x.as_str()) != Some("locate") {
                continue;
            }
            let Some(tdf) = step.get("term_doc_freq").and_then(|x| x.as_object()) else {
                continue;
            };
            for (term, cnt) in tdf {
                if cnt.as_u64() != Some(0)
                    || term.len() < 2
                    || !seen_missed_terms.insert(term.clone())
                {
                    continue;
                }
                let cross = retriever.locate(LocateRequest {
                    query: Some(term.clone()),
                    scopes: vec!["all".into()],
                    limit: Some(5),
                    ..Default::default()
                });
                let Ok(res) = cross else { continue };
                if !res.hits.is_empty() || res.related_evidence.is_empty() {
                    continue;
                }
                process_missed_term_evidence(state, &tr.trace_id, term, &res.related_evidence, col)?;
            }
        }
    }
    Ok(())
}

fn scan_inbox_learnings(state: &AppState, col: &mut ScanCollector<'_>) -> Result<()> {
    let (recent_lrns, _, _) = state.store.search_learnings(&kernel_store::LearningSearchFilter { query: None, status: Some("inbox"), learning_type: None, source_slug: None, limit: 40, offset: 0 }, &ScopeFilter::All)?;
    let mut lrn_added = 0usize;
    for l in recent_lrns {
        if lrn_added >= 10 {
            break;
        }
        if l.summary.trim().is_empty() || l.suggested_targets.is_empty() {
            continue;
        }
        let target_key = l.suggested_targets[0].clone();
        let dl_ref = l.external_dl_id.clone().unwrap_or_else(|| l.id.clone());
        let title = format!("Promote {} -> {}", dl_ref, target_key);
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !col.existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        col.created_ids.push(id.clone());
        let mut body = format!("## Summary\n\n{}", l.summary);
        if !l.details.is_empty() {
            body.push_str(&format!("\n\n## Details\n\n{}", l.details));
        }
        if !l.why_reusable.is_empty() {
            body.push_str(&format!("\n\n## Why Reusable\n\n{}", l.why_reusable));
        }
        col.ops.push(MonotonicOp::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Inbox {} learning '{}' already targets '{}' (pattern: {}).",
                l.learning_type,
                l.summary.chars().take(100).collect::<String>(),
                target_key,
                if l.pattern_key.is_empty() {
                    "none"
                } else {
                    &l.pattern_key
                }
            ),
            target_memory_key: target_key,
            payload: json!({
                "learning_id": l.id,
                "dl_id": dl_ref,
                "title": l.summary.chars().take(90).collect::<String>(),
                "description": l.summary,
                "body": body,
                "pattern_key": l.pattern_key,
                "related_files": l.related_files,
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: vec![dl_ref],
            source_turn_refs: Vec::new(),
            dream_run_id: None,
            timestamp: col.now.to_string(),
        });
        lrn_added += 1;
    }
    Ok(())
}

fn scan_stale_memories(
    state: &AppState,
    traces: &[RecallTraceRecord],
    existing: &[ReflectionProposal],
    col: &mut ScanCollector<'_>,
) {
    let graph = state.store.graph();
    let mut pending_fix_stale_keys: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" && p.kind == "fix_stale")
        .map(|p| p.target_memory_key.clone())
        .collect();
    let mut stale_fb_added = 0usize;
    for tr in traces {
        if tr.outcome != "stale" {
            continue;
        }
        for target_key in extract_stale_trace_target_keys(&graph, tr) {
            if stale_fb_added < 5 && pending_fix_stale_keys.insert(target_key.clone()) {
                let (id, _, op) =
                    build_stale_feedback_proposal_op(&target_key, &tr.trace_id, &tr.notes, col.now);
                col.created_ids.push(id);
                col.ops.push(op);
                stale_fb_added += 1;
            }
        }
    }

    let now_dt = Utc::now();
    let mut stale_added = 0usize;
    for node in graph
        .init_keys
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
    {
        if stale_added >= 5 {
            break;
        }
        let f = assess_freshness(&node.freshness_profile, &node.last_updated_at, now_dt);
        if f.freshness != "stale" {
            continue;
        }
        let title = format!("Review & confirm stale init root {}", node.key);
        let sig = format!("fix_stale:{}:{}", node.key, title);
        if !col.existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        col.created_ids.push(id.clone());
        col.ops.push(MonotonicOp::ReflectionProposalUpsert {
            id,
            kind: "fix_stale".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "init_set memory '{}' (profile={}) is stale: {}. Approve to refresh last_confirmed_at after review.",
                node.key, f.profile, f.guidance
            ),
            target_memory_key: node.key.clone(),
            payload: json!({ "confirm_fresh": true }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: Vec::new(),
            dream_run_id: None,
            timestamp: col.now.to_string(),
        });
        stale_added += 1;
    }
}

fn scan_high_signal_turns(state: &AppState, col: &mut ScanCollector<'_>) -> Result<()> {
    let sig_turns = state.store.list_undreamed_turns(true, 60)?;
    let mut sig_added = 0usize;
    for t in &sig_turns {
        if sig_added >= 5 {
            break;
        }
        let is_rule_or_corr = t
            .signal_tags
            .iter()
            .any(|tag| tag == "durable_rule" || tag == "user_correction");
        if !is_rule_or_corr {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        let short_hash = &compute_revision(&[&turn_ref])[..8];
        let target_key = format!("workspace.rule.{}", short_hash);
        let preview: String = t.content.chars().take(72).collect();
        let title = format!("Consolidate user rule from {}", turn_ref);
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !col.existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        col.created_ids.push(id.clone());
        col.ops.push(MonotonicOp::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Undreamed user turn {} carried signal tag(s) {:?}: {}",
                turn_ref, t.signal_tags, preview
            ),
            target_memory_key: target_key,
            payload: json!({
                "title": preview,
                "description": preview,
                "body": format!(
                    "## Source Turn ({})\n\n{}",
                    turn_ref,
                    t.content.chars().take(1200).collect::<String>()
                ),
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: vec![turn_ref],
            dream_run_id: None,
            timestamp: col.now.to_string(),
        });
        sig_added += 1;
    }
    Ok(())
}

type TermSessionMap = BTreeMap<String, (HashSet<String>, Vec<String>)>;

fn collect_undreamed_term_sessions(state: &AppState) -> Result<TermSessionMap> {
    let undreamed_all = state.store.list_undreamed_turns(false, 120)?;
    let mut term_sessions: TermSessionMap = BTreeMap::new();
    for t in &undreamed_all {
        if t.role != "user" {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        for term in tokenize_query_terms(&t.content) {
            if term.chars().count() < 4 {
                continue;
            }
            let entry = term_sessions.entry(term).or_default();
            if entry.0.insert(t.session_id.clone()) && entry.1.len() < 5 {
                entry.1.push(turn_ref.clone());
            }
        }
    }
    Ok(term_sessions)
}

fn scan_recurring_undreamed_terms(
    state: &AppState,
    retriever: &WhiteBoxRetriever<'_>,
    col: &mut ScanCollector<'_>,
) -> Result<()> {
    let term_sessions = collect_undreamed_term_sessions(state)?;
    let mut recurring_added = 0usize;
    for (term, (sess_set, refs)) in term_sessions {
        if recurring_added >= 3 || sess_set.len() < 2 {
            continue;
        }
        let check = retriever.locate(LocateRequest {
            query: Some(term.clone()),
            limit: Some(1),
            ..Default::default()
        });
        let Ok(res) = check else { continue };
        if !res.hits.is_empty() {
            continue;
        }
        let short_hash = &compute_revision(&[&term])[..8];
        let target_key = format!("workspace.topic.{}", short_hash);
        let title = format!(
            "Recurring conversation topic '{}' ({} sessions)",
            term,
            sess_set.len()
        );
        let sig = format!("promote_learning:{}:{}", target_key, title);
        if !col.existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        col.created_ids.push(id.clone());
        col.ops.push(MonotonicOp::ReflectionProposalUpsert {
            id,
            kind: "promote_learning".into(),
            status: "pending".into(),
            title,
            rationale: format!(
                "Term '{}' appeared across {} distinct undreamed sessions ({:?}) with 0 curated memory hits.",
                term,
                sess_set.len(),
                refs
            ),
            target_memory_key: target_key,
            payload: json!({
                "title": format!("Recurring topic: {}", term),
                "description": format!(
                    "Synthesize durable knowledge about '{}' seen across {} sessions.",
                    term,
                    sess_set.len()
                ),
                "body": format!("## Recurring References\n\nObserved across turns: {:?}", refs),
                "aliases": [term],
            }),
            source_trace_ids: Vec::new(),
            source_learning_ids: Vec::new(),
            source_turn_refs: refs,
            dream_run_id: None,
            timestamp: col.now.to_string(),
        });
        recurring_added += 1;
    }
    Ok(())
}

/// Deterministic zero-token CPU scanner that turns recall_traces (missed / 0-doc terms),
/// unpromoted learnings with suggested targets, and stale memories into structured
/// ReflectionProposals awaiting human or agent approval.
pub fn run_reflection_scan(state: &AppState, actor: ActorRef) -> Result<Vec<ReflectionProposal>> {
    let existing = state
        .store
        .list_reflection_proposals(None, 200, &ScopeFilter::All)?;
    let existing_sigs: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| format!("{}:{}:{}", p.kind, p.target_memory_key, p.title))
        .collect();

    let now = now_utc_rfc3339();
    let mut col = ScanCollector {
        existing_sigs,
        ops: Vec::new(),
        created_ids: Vec::new(),
        now: &now,
    };

    let traces = state.store.list_recall_traces(60)?;
    let retriever = WhiteBoxRetriever::new(&state.store);
    scan_missed_trace_terms(state, &traces, &retriever, &mut col)?;
    scan_inbox_learnings(state, &mut col)?;
    scan_stale_memories(state, &traces, &existing, &mut col);
    scan_high_signal_turns(state, &mut col)?;
    scan_recurring_undreamed_terms(state, &retriever, &mut col)?;

    if !col.ops.is_empty() {
        state.store.append_monotonic_ops(actor, None, col.ops)?;
        state.emit(
            "reflection_scanned",
            &col.created_ids.len().to_string(),
            None,
            None,
        );
    }

    let mut out = Vec::new();
    for id in col.created_ids {
        out.extend(state.store.get_reflection_proposal(&id)?);
    }
    Ok(out)
}
