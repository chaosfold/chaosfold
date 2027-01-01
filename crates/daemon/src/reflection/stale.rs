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
    let mut explicit_stale = std::collections::BTreeSet::new();
    for st in &tr.steps {
        if st.get("kind").and_then(Value::as_str) != Some("feedback_target") {
            continue;
        }
        let fb_out = st.get("feedback_outcome").and_then(Value::as_str);
        if fb_out.is_some() && fb_out != Some("stale") {
            continue;
        }
        for k in st
            .get("target_keys")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            explicit_stale.insert(k.to_string());
        }
    }
    let raw_keys = if explicit_stale.is_empty() {
        let eligible_steps: Vec<Value> = tr
            .steps
            .iter()
            .filter(|st| {
                let is_fb = st.get("kind").and_then(Value::as_str) == Some("feedback_target");
                let non_stale = st
                    .get("feedback_outcome")
                    .and_then(Value::as_str)
                    .is_some_and(|o| o != "stale");
                !(is_fb && non_stale)
            })
            .cloned()
            .collect();
        kernel_store::activation::resolve_feedback_target_keys(&eligible_steps, None)
    } else {
        explicit_stale
    };
    let mut resolved = Vec::new();
    for raw_k in raw_keys {
        if let Some(canon) = graph.resolve_key(&raw_k) {
            let node = &graph.nodes_by_key[canon];
            if node.status == "active"
                && node.superseded_by.is_empty()
                && kernel_store::graph::is_timestamp_not_after(
                    node.effective_freshness_ts(),
                    &tr.updated_at,
                )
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
    let graph = state.store.graph();
    let targets = extract_stale_trace_target_keys(&graph, &tr);
    enqueue_stale_proposals_for_resolved_keys(state, actor, trace_id, &targets, &tr.notes, &graph)
}

/// Event-scoped stale proposal enqueueing used directly by `memory_feedback` so current-event
/// target keys and notes never inherit unrelated historical feedback targets or lose targets to
/// diagnostic step truncation.
pub fn enqueue_stale_feedback_proposals_for_event(
    state: &AppState,
    actor: ActorRef,
    trace_id: &str,
    event_targets: Option<&[String]>,
    event_ts: &str,
    notes: &str,
) -> usize {
    let Some(raw_targets) = event_targets else {
        return enqueue_stale_feedback_proposals(state, actor, trace_id);
    };
    if raw_targets.is_empty() {
        return 0;
    }
    let graph = state.store.graph();
    let trace_ts = if !event_ts.trim().is_empty() {
        event_ts.to_string()
    } else {
        now_utc_rfc3339()
    };
    let mut resolved = Vec::new();
    for raw_k in raw_targets {
        if let Some(canon) = graph.resolve_key(raw_k) {
            let node = &graph.nodes_by_key[canon];
            if node.status == "active"
                && node.superseded_by.is_empty()
                && kernel_store::graph::is_timestamp_not_after(
                    node.effective_freshness_ts(),
                    &trace_ts,
                )
                && !resolved.contains(&node.key)
            {
                resolved.push(node.key.clone());
            }
        }
    }
    enqueue_stale_proposals_for_resolved_keys(state, actor, trace_id, &resolved, notes, &graph)
}

fn enqueue_stale_proposals_for_resolved_keys(
    state: &AppState,
    actor: ActorRef,
    trace_id: &str,
    target_keys: &[String],
    notes: &str,
    graph: &MemoryGraph,
) -> usize {
    let existing = state
        .store
        .list_reflection_proposals(Some("pending"), 200, &ScopeFilter::All)
        .unwrap_or_default();
    let mut pending_keys: HashSet<String> = existing
        .into_iter()
        .filter(|p| p.kind == "fix_stale")
        .map(|p| p.target_memory_key)
        .collect();
    let now = now_utc_rfc3339();
    let mut ops_by_scope: BTreeMap<String, Vec<(String, MonotonicOp)>> = BTreeMap::new();
    for target_key in target_keys {
        if pending_keys.insert(target_key.clone()) {
            let scope_id = graph.nodes_by_key[target_key].scope_id.clone();
            let (id, _, op) =
                build_stale_feedback_proposal_op(target_key, trace_id, notes, &now);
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
