use crate::state::AppState;
use kernel_core::models::{new_ulid, now_utc_rfc3339, RecallTraceRecord};
use kernel_core::ops::ActorRef;
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::MemoryGraph;
use kernel_store::MonotonicOp;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub fn extract_stale_trace_target_keys(
    graph: &MemoryGraph,
    tr: &RecallTraceRecord,
) -> Vec<String> {
    let mut last_fb_step: Option<&Value> = None;
    for st in &tr.steps {
        if st.get("kind").and_then(Value::as_str) == Some("feedback_target") {
            last_fb_step = Some(st);
        }
    }
    let raw_keys = kernel_store::activation::resolve_feedback_target_keys(&tr.steps, last_fb_step);
    let mut resolved = Vec::new();
    for raw_k in raw_keys {
        if let Some(canon) = graph.resolve_key(&raw_k) {
            let node = &graph.nodes_by_key[canon];
            if node.status == "active"
                && node.superseded_by.is_empty()
                && node.last_updated_at.as_str() <= tr.updated_at.as_str()
                && !resolved.contains(&node.key)
            {
                resolved.push(node.key.clone());
            }
        }
    }
    resolved
}

pub fn build_stale_feedback_proposal_op(
    target_key: &str,
    trace_id: &str,
    notes: &str,
    now: &str,
) -> (String, String, MonotonicOp) {
    let id = format!("prp_{}", new_ulid());
    let title = format!("Revise stale-flagged memory {}", target_key);
    let note_clean = notes.trim();
    let note_part = if note_clean.is_empty() {
        String::new()
    } else {
        format!(" Notes: {}", note_clean)
    };
    let rationale = format!(
        "Memory '{}' was explicitly flagged stale in recall trace {}.{} Patch or supersede via `chaosfold memory upsert`.",
        target_key, trace_id, note_part
    );
    let op = MonotonicOp::ReflectionProposalUpsert {
        id: id.clone(),
        kind: "fix_stale".into(),
        status: "pending".into(),
        title: title.clone(),
        rationale,
        target_memory_key: target_key.to_string(),
        payload: json!({
            "confirm_fresh": true,
            "flagged_stale": true,
            "notes": note_clean,
        }),
        source_trace_ids: vec![trace_id.to_string()],
        source_learning_ids: Vec::new(),
        source_turn_refs: Vec::new(),
        dream_run_id: None,
        timestamp: now.to_string(),
    };
    (id, title, op)
}

pub fn enqueue_stale_feedback_proposals(
    state: &AppState,
    actor: ActorRef,
    trace_id: &str,
) -> usize {
    let Some(tr) = state.store.get_recall_trace(trace_id).ok().flatten() else {
        return 0;
    };
    let existing = state
        .store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)
        .unwrap_or_default();
    let mut pending_keys: HashSet<String> = existing
        .into_iter()
        .filter(|p| p.kind == "fix_stale")
        .map(|p| p.target_memory_key)
        .collect();
    let graph = state.store.graph();
    let now = now_utc_rfc3339();
    let mut ops_by_scope: BTreeMap<String, Vec<(String, MonotonicOp)>> = BTreeMap::new();
    for target_key in extract_stale_trace_target_keys(&graph, &tr) {
        if pending_keys.insert(target_key.clone()) {
            let scope_id = graph.nodes_by_key[&target_key].scope_id.clone();
            let (id, _, op) =
                build_stale_feedback_proposal_op(&target_key, &tr.trace_id, &tr.notes, &now);
            ops_by_scope.entry(scope_id).or_default().push((id, op));
        }
    }
    let mut queued = 0usize;
    for (scope_id, items) in ops_by_scope {
        let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
        let batch: Vec<MonotonicOp> = items.into_iter().map(|(_, op)| op).collect();
        if state
            .store
            .append_monotonic_ops(actor.clone(), Some(&scope_id), batch)
            .is_ok()
        {
            for id in ids {
                state.emit("reflection_created", &id, None, None);
                queued += 1;
            }
        }
    }
    queued
}
