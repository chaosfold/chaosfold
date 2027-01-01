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
use kernel_search::{CrossEntityHit, LocateRequest, WhiteBoxRetriever};
use kernel_store::tokenizer::tokenize_query_terms;
use kernel_store::MonotonicOp;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

struct ScanCollector<'a> {
    existing_sigs: HashSet<String>,
    ops: Vec<(String, MonotonicOp)>,
    created_ids: Vec<String>,
    now: &'a str,
    scope_filter: &'a ScopeFilter,
}

impl ScanCollector<'_> {
    fn scope_allowed(&self, state: &AppState, raw_scope: &str) -> bool {
        matches!(self.scope_filter, ScopeFilter::All)
            || self.scope_filter.matches(&canonical_scan_scope(state, raw_scope))
    }
}

fn canonical_scan_scope(state: &AppState, raw_scope: &str) -> String {
    let trimmed = raw_scope.trim();
    if trimmed.is_empty() || kernel_core::scope::is_scope_filter_keyword(trimmed) {
        kernel_core::branding::DEFAULT_SCOPE_ID.to_string()
    } else {
        state.store.resolve_canonical_scope(trimmed)
    }
}

fn trace_proposal_scope_and_filter(
    state: &AppState,
    tr: &RecallTraceRecord,
    caller_filter: &ScopeFilter,
) -> Option<(String, ScopeFilter)> {
    let resolve = |raw: &str| state.store.resolve_canonical_scope(raw);
    let prov = kernel_store::TraceProvenance::from_control_plane_steps(&tr.steps, &resolve);
    // Conservative subset visibility: guarantees `scopes(prov) ⊆ scopes(caller_filter)` and
    // hides `AllOrUnknown` / multi-project / `Layered` traces from narrower callers.
    if !prov.is_visible_under(caller_filter, &resolve) {
        return None;
    }
    let default_scope = kernel_core::branding::DEFAULT_SCOPE_ID.to_string();
    match prov {
        kernel_store::TraceProvenance::ExactProject(p) => {
            let scope = canonical_scan_scope(state, &p);
            Some((scope.clone(), ScopeFilter::Exact { scope_id: scope }))
        }
        kernel_store::TraceProvenance::Layered(p) => {
            let scope = canonical_scan_scope(state, &p);
            Some((scope.clone(), ScopeFilter::Layered { project: scope }))
        }
        kernel_store::TraceProvenance::Personal | kernel_store::TraceProvenance::AllOrUnknown => {
            Some((
                default_scope.clone(),
                ScopeFilter::Exact {
                    scope_id: default_scope,
                },
            ))
        }
    }
}

/// Computes the least-permissive (most confidential) scope for a reflection proposal
/// combining a source artifact (trace/learning) and a target memory.
/// Never downgrades project-scoped source content into shared `personal`, and rejects
/// disjoint cross-project source/target pairs.
fn narrowest_proposal_scope(
    state: &AppState,
    source_scope: &str,
    target_key: &str,
) -> Option<String> {
    let src = canonical_scan_scope(state, source_scope);
    let default_scope = kernel_core::branding::DEFAULT_SCOPE_ID;
    let trimmed = target_key.trim();
    let tgt = if trimmed.is_empty() {
        src.clone()
    } else {
        let graph = state.store.graph();
        if let Some(canon) = graph.resolve_key(trimmed) {
            canonical_scan_scope(state, &graph.nodes_by_key[canon].scope_id)
        } else {
            drop(graph);
            match state.store.get_memory(trimmed) {
                Ok(Some(mem)) => canonical_scan_scope(state, &mem.scope_id),
                Ok(None) => src.clone(),
                Err(_) => return None,
            }
        }
    };
    if src == tgt || tgt == default_scope {
        Some(src)
    } else if src == default_scope {
        Some(tgt)
    } else {
        None
    }
}

fn proposal_dedup_sig(scope_id: &str, kind: &str, target_key: &str, title: &str) -> String {
    format!("{}\0{}\0{}\0{}", scope_id, kind, target_key, title)
}

fn propose_alias_for_missed_term(
    scope_id: String,
    trace_id: &str,
    term: &str,
    target_key: String,
    evidence_count: usize,
    src_lrn_ids: Vec<String>,
    col: &mut ScanCollector<'_>,
) {
    let title = format!("Add alias '{}' to {}", term, target_key);
    let sig = proposal_dedup_sig(&scope_id, "add_alias", &target_key, &title);
    if !col.existing_sigs.insert(sig) {
        return;
    }
    let id = format!("prp_{}", new_ulid());
    col.created_ids.push(id.clone());
    col.ops.push((
        scope_id,
        MonotonicOp::ReflectionProposalUpsert {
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
        },
    ));
}

fn propose_promote_for_missed_term(
    state: &AppState,
    source_scope: &str,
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
    let Some(scope_id) = narrowest_proposal_scope(state, source_scope, &target_key) else {
        return;
    };
    if !col.scope_allowed(state, &scope_id) {
        return;
    }
    let title = format!("Promote '{}' evidence into {}", term, target_key);
    let sig = proposal_dedup_sig(&scope_id, "promote_learning", &target_key, &title);
    if !col.existing_sigs.insert(sig) {
        return;
    }
    let id = format!("prp_{}", new_ulid());
    col.created_ids.push(id.clone());
    col.ops.push((
        scope_id,
        MonotonicOp::ReflectionProposalUpsert {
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
        },
    ));
}

fn process_missed_term_evidence(
    state: &AppState,
    trace_scope: &str,
    trace_filter: &ScopeFilter,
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
            let (lrns, _, _) = state.store.search_learnings(&kernel_store::LearningSearchFilter { query: Some(&ev.subtitle), status: None, learning_type: None, source_slug: None, limit: 1, offset: 0 }, trace_filter)?;
            if let Some(l) = lrns.first() {
                if let Some(tgt) = l.suggested_targets.first() {
                    suggested_target = Some(tgt.clone());
                }
            }
        }
    }

    if let Some(target_key) = suggested_target {
        if let Some(scope_id) = narrowest_proposal_scope(state, trace_scope, &target_key) {
            if col.scope_allowed(state, &scope_id) {
                propose_alias_for_missed_term(
                    scope_id,
                    trace_id,
                    term,
                    target_key,
                    related_evidence.len(),
                    src_lrn_ids,
                    col,
                );
            }
        }
    } else {
        propose_promote_for_missed_term(
            state,
            trace_scope,
            trace_id,
            term,
            &related_evidence[0],
            src_lrn_ids,
            col,
        );
    }
    Ok(())
}

fn scan_missed_trace_terms(
    state: &AppState,
    traces: &[RecallTraceRecord],
    retriever: &WhiteBoxRetriever<'_>,
    col: &mut ScanCollector<'_>,
) -> Result<()> {
    let mut seen_missed_terms: HashSet<(String, String)> = HashSet::new();
    for tr in traces {
        let Some((tr_scope, tr_filter)) = trace_proposal_scope_and_filter(state, tr, col.scope_filter) else {
            continue;
        };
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
                    || !seen_missed_terms.insert((tr_scope.clone(), term.clone()))
                {
                    continue;
                }
                let cross = retriever.locate_with_policy(
                    LocateRequest {
                        query: Some(term.clone()),
                        scopes: vec!["all".into()],
                        scope: Some(tr_filter.clone()),
                        limit: Some(5),
                        ..Default::default()
                    },
                    kernel_search::TracePolicy::Suppress,
                );
                let Ok(res) = cross else { continue };
                if !res.hits.is_empty() || res.related_evidence.is_empty() {
                    continue;
                }
                process_missed_term_evidence(
                    state,
                    &tr_scope,
                    &tr_filter,
                    &tr.trace_id,
                    term,
                    &res.related_evidence,
                    col,
                )?;
            }
        }
    }
    Ok(())
}

fn scan_inbox_learnings(state: &AppState, col: &mut ScanCollector<'_>) -> Result<()> {
    let (recent_lrns, _, _) = state.store.search_learnings(&kernel_store::LearningSearchFilter { query: None, status: Some("inbox"), learning_type: None, source_slug: None, limit: 40, offset: 0 }, col.scope_filter)?;
    let mut lrn_added = 0usize;
    for l in recent_lrns {
        if lrn_added >= 10 {
            break;
        }
        if l.summary.trim().is_empty() || l.suggested_targets.is_empty() || !col.scope_allowed(state, &l.scope_id) {
            continue;
        }
        let target_key = l.suggested_targets[0].clone();
        let Some(scope_id) = narrowest_proposal_scope(state, &l.scope_id, &target_key) else {
            continue;
        };
        if !col.scope_allowed(state, &scope_id) {
            continue;
        }
        let dl_ref = l.external_dl_id.clone().unwrap_or_else(|| l.id.clone());
        let title = format!("Promote {} -> {}", dl_ref, target_key);
        let sig = proposal_dedup_sig(&scope_id, "promote_learning", &target_key, &title);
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
        col.ops.push((
            scope_id,
            MonotonicOp::ReflectionProposalUpsert {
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
            },
        ));
        lrn_added += 1;
    }
    Ok(())
}

fn scan_stale_init_roots(
    state: &AppState,
    graph: &kernel_store::MemoryGraph,
    col: &mut ScanCollector<'_>,
) {
    let now_dt = Utc::now();
    let mut stale_added = 0usize;
    for node in graph
        .init_keys
        .iter()
        .filter_map(|k| graph.nodes_by_key.get(k))
    {
        if stale_added >= 5 || !col.scope_allowed(state, &node.scope_id) {
            continue;
        }
        let f = assess_freshness(&node.freshness_profile, node.effective_freshness_ts(), now_dt);
        if f.freshness != "stale" {
            continue;
        }
        let scope_id = canonical_scan_scope(state, &node.scope_id);
        let title = format!("Review & confirm stale init root {}", node.key);
        let sig = proposal_dedup_sig(&scope_id, "fix_stale", &node.key, &title);
        if !col.existing_sigs.insert(sig) {
            continue;
        }
        let id = format!("prp_{}", new_ulid());
        col.created_ids.push(id.clone());
        col.ops.push((
            scope_id,
            MonotonicOp::ReflectionProposalUpsert {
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
            },
        ));
        stale_added += 1;
    }
}

fn scan_stale_memories(
    state: &AppState,
    traces: &[RecallTraceRecord],
    existing: &[ReflectionProposal],
    col: &mut ScanCollector<'_>,
) {
    let graph = state.store.graph();
    let mut pending_fix_stale_keys: HashSet<(String, String)> = existing
        .iter()
        .filter(|p| p.status == "pending" && p.kind == "fix_stale")
        .map(|p| (canonical_scan_scope(state, &p.scope_id), p.target_memory_key.clone()))
        .collect();
    let mut stale_fb_added = 0usize;
    for tr in traces {
        if tr.outcome != "stale" {
            continue;
        }
        let Some((tr_scope, _)) = trace_proposal_scope_and_filter(state, tr, col.scope_filter) else {
            continue;
        };
        for target_key in extract_stale_trace_target_keys(&graph, tr) {
            let Some(scope_id) = narrowest_proposal_scope(state, &tr_scope, &target_key) else {
                continue;
            };
            if !col.scope_allowed(state, &scope_id) {
                continue;
            }
            if stale_fb_added < 5 && pending_fix_stale_keys.insert((scope_id.clone(), target_key.clone())) {
                let (id, _, op) =
                    build_stale_feedback_proposal_op(&target_key, &tr.trace_id, &tr.notes, col.now);
                col.created_ids.push(id);
                col.ops.push((scope_id, op));
                stale_fb_added += 1;
            }
        }
    }

    scan_stale_init_roots(state, &graph, col);
}

fn build_high_signal_turn_op(
    scope_id: String,
    turn_ref: String,
    target_key: String,
    t: &kernel_core::models::TranscriptTurn,
    col: &mut ScanCollector<'_>,
) -> bool {
    let preview: String = t.content.chars().take(72).collect();
    let title = format!("Consolidate user rule from {}", turn_ref);
    let sig = proposal_dedup_sig(&scope_id, "promote_learning", &target_key, &title);
    if !col.existing_sigs.insert(sig) {
        return false;
    }
    let id = format!("prp_{}", new_ulid());
    col.created_ids.push(id.clone());
    col.ops.push((
        scope_id,
        MonotonicOp::ReflectionProposalUpsert {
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
        },
    ));
    true
}

fn scan_high_signal_turns(state: &AppState, col: &mut ScanCollector<'_>) -> Result<()> {
    let sig_turns = state.store.list_undreamed_turns(true, 60)?;
    let mut sig_added = 0usize;
    for t in &sig_turns {
        if sig_added >= 5 {
            break;
        }
        if !t
            .signal_tags
            .iter()
            .any(|tag| tag == "durable_rule" || tag == "user_correction")
        {
            continue;
        }
        let Some(sess) = state
            .store
            .get_transcript_session(&t.session_id)?
            .filter(|s| !s.purged)
        else {
            continue;
        };
        let sess_scope = canonical_scan_scope(state, &sess.scope_id);
        if !col.scope_allowed(state, &sess_scope) {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        let short_hash = &compute_revision(&[&turn_ref])[..8];
        let target_key = format!("workspace.rule.{}", short_hash);
        let Some(scope_id) = narrowest_proposal_scope(state, &sess_scope, &target_key) else {
            continue;
        };
        if !col.scope_allowed(state, &scope_id) {
            continue;
        }
        if build_high_signal_turn_op(scope_id, turn_ref, target_key, t, col) {
            sig_added += 1;
        }
    }
    Ok(())
}

type ScopedTermSessionMap = BTreeMap<(String, String), (HashSet<String>, Vec<String>)>;

fn collect_undreamed_term_sessions(
    state: &AppState,
    scope_filter: &ScopeFilter,
) -> Result<ScopedTermSessionMap> {
    let undreamed_all = state.store.list_undreamed_turns(false, 120)?;
    let mut term_sessions: ScopedTermSessionMap = BTreeMap::new();
    let mut sess_scopes: BTreeMap<String, Option<String>> = BTreeMap::new();
    for t in &undreamed_all {
        if t.role != "user" {
            continue;
        }
        let scope_opt = if let Some(cached) = sess_scopes.get(&t.session_id) {
            cached.clone()
        } else {
            let resolved = state
                .store
                .get_transcript_session(&t.session_id)?
                .filter(|s| !s.purged)
                .map(|s| canonical_scan_scope(state, &s.scope_id));
            sess_scopes.insert(t.session_id.clone(), resolved.clone());
            resolved
        };
        let Some(scope_id) = scope_opt else {
            continue;
        };
        if !matches!(scope_filter, ScopeFilter::All) && !scope_filter.matches(&scope_id) {
            continue;
        }
        let turn_ref = format!("{}#{}", t.session_id, t.turn_index);
        for term in tokenize_query_terms(&t.content) {
            if term.chars().count() < 4 {
                continue;
            }
            let entry = term_sessions.entry((scope_id.clone(), term)).or_default();
            if entry.0.insert(t.session_id.clone()) && entry.1.len() < 5 {
                entry.1.push(turn_ref.clone());
            }
        }
    }
    Ok(term_sessions)
}

fn build_recurring_topic_op(
    state: &AppState,
    source_scope: &str,
    term: &str,
    session_count: usize,
    refs: Vec<String>,
    col: &mut ScanCollector<'_>,
) -> Option<(String, (String, MonotonicOp))> {
    let short_hash = &compute_revision(&[term])[..8];
    let target_key = format!("workspace.topic.{}", short_hash);
    let scope_id = narrowest_proposal_scope(state, source_scope, &target_key)?;
    if !col.scope_allowed(state, &scope_id) {
        return None;
    }
    let title = format!("Recurring conversation topic '{}' ({} sessions)", term, session_count);
    let sig = proposal_dedup_sig(&scope_id, "promote_learning", &target_key, &title);
    if !col.existing_sigs.insert(sig) {
        return None;
    }
    let id = format!("prp_{}", new_ulid());
    let op = MonotonicOp::ReflectionProposalUpsert {
        id: id.clone(),
        kind: "promote_learning".into(),
        status: "pending".into(),
        title,
        rationale: format!(
            "Term '{}' appeared across {} distinct undreamed sessions ({:?}) with 0 curated memory hits.",
            term, session_count, refs
        ),
        target_memory_key: target_key,
        payload: json!({
            "title": format!("Recurring topic: {}", term),
            "description": format!(
                "Synthesize durable knowledge about '{}' seen across {} sessions.",
                term, session_count
            ),
            "body": format!("## Recurring References\n\nObserved across turns: {:?}", refs),
            "aliases": [term],
        }),
        source_trace_ids: Vec::new(),
        source_learning_ids: Vec::new(),
        source_turn_refs: refs,
        dream_run_id: None,
        timestamp: col.now.to_string(),
    };
    Some((id, (scope_id, op)))
}

fn scan_recurring_undreamed_terms(
    state: &AppState,
    retriever: &WhiteBoxRetriever<'_>,
    col: &mut ScanCollector<'_>,
) -> Result<()> {
    let term_sessions = collect_undreamed_term_sessions(state, col.scope_filter)?;
    let mut recurring_added = 0usize;
    for ((scope_id, term), (sess_set, refs)) in term_sessions {
        if recurring_added >= 3 || sess_set.len() < 2 {
            continue;
        }
        let scope_filter = kernel_core::scope::build_scope_filter(
            &scope_id,
            state.store.live_config().scope_mode,
            None,
        );
        let check = retriever.locate_with_policy(
            LocateRequest {
                query: Some(term.clone()),
                scope: Some(scope_filter),
                limit: Some(1),
                ..Default::default()
            },
            kernel_search::TracePolicy::Suppress,
        );
        let Ok(res) = check else { continue };
        if !res.hits.is_empty() {
            continue;
        }
        if let Some((id, scoped_op)) =
            build_recurring_topic_op(state, &scope_id, &term, sess_set.len(), refs, col)
        {
            col.created_ids.push(id);
            col.ops.push(scoped_op);
            recurring_added += 1;
        }
    }
    Ok(())
}

/// Deterministic zero-token CPU scanner that turns recall_traces (missed / 0-doc terms),
/// unpromoted learnings with suggested targets, and stale memories into structured
/// ReflectionProposals awaiting human or agent approval.
pub fn run_reflection_scan(state: &AppState, actor: ActorRef) -> Result<Vec<ReflectionProposal>> {
    run_reflection_scan_scoped(state, actor, &ScopeFilter::All)
}

pub fn run_reflection_scan_scoped(
    state: &AppState,
    actor: ActorRef,
    scope_filter: &ScopeFilter,
) -> Result<Vec<ReflectionProposal>> {
    let canon_filter = state.store.try_resolve_scope_filter(scope_filter.clone())?;
    let mut existing = state
        .store
        .list_reflection_proposals(None, 200, &canon_filter)?;
    existing.retain(|p| {
        kernel_app::knowledge::is_reflection_proposal_visible(&state.store, &canon_filter, p)
    });
    let existing_sigs: HashSet<String> = existing
        .iter()
        .filter(|p| p.status == "pending" || p.status == "applied")
        .map(|p| {
            proposal_dedup_sig(
                &canonical_scan_scope(state, &p.scope_id),
                &p.kind,
                &p.target_memory_key,
                &p.title,
            )
        })
        .collect();
    let now = now_utc_rfc3339();
    let mut col = ScanCollector {
        existing_sigs,
        ops: Vec::new(),
        created_ids: Vec::new(),
        now: &now,
        scope_filter: &canon_filter,
    };

    let traces = state.store.list_recall_traces(60)?;
    let retriever = WhiteBoxRetriever::new(&state.store);
    scan_missed_trace_terms(state, &traces, &retriever, &mut col)?;
    scan_inbox_learnings(state, &mut col)?;
    scan_stale_memories(state, &traces, &existing, &mut col);
    scan_high_signal_turns(state, &mut col)?;
    scan_recurring_undreamed_terms(state, &retriever, &mut col)?;

    if !col.ops.is_empty() {
        state.store.append_scoped_monotonic_ops(actor, col.ops)?;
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
