mod apply;
mod apply_memory;
mod scan;
mod stale;

use crate::state::AppState;
use anyhow::Result;
use kernel_core::models::{new_ulid, now_utc_rfc3339, ReflectionProposal};
use kernel_core::ops::ActorRef;
use serde_json::Value;

pub use apply::{
    apply_reflection_proposal, apply_reflection_proposal_with_cap, reject_reflection_proposal,
    reject_reflection_proposal_with_cap,
};
pub use scan::{run_reflection_scan, run_reflection_scan_scoped};
pub use stale::{
    build_stale_feedback_proposal_op, enqueue_stale_feedback_proposals,
    enqueue_stale_feedback_proposals_for_event, extract_stale_trace_target_keys,
};

#[derive(Debug, Clone, Default)]
pub struct CustomProposalInput {
    pub kind: String,
    pub title: String,
    pub rationale: String,
    pub target_memory_key: String,
    pub payload: Value,
    pub source_trace_ids: Vec<String>,
    pub source_learning_ids: Vec<String>,
    pub source_turn_refs: Vec<String>,
    pub dream_run_id: Option<String>,
}

fn resolve_ws_scope_if_present(state: &AppState, raw_ws: &str) -> Option<String> {
    let trimmed = raw_ws.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ws = state.store.get_workstream_by_id_or_slug(trimmed).ok().flatten()?;
    let ws_scope = state.store.resolve_canonical_scope(&ws.scope_id);
    (!ws_scope.is_empty() && !kernel_core::scope::is_scope_filter_keyword(&ws_scope))
        .then_some(ws_scope)
}

fn resolve_existing_target_scope(
    state: &AppState,
    kind: &str,
    target_memory_key: &str,
    payload: &Value,
) -> Option<String> {
    if kind.trim() == "update_ws_cautions" {
        if let Some(slug) = payload.get("workstream_slug").and_then(Value::as_str) {
            if let Some(sc) = resolve_ws_scope_if_present(state, slug) {
                return Some(sc);
            }
        }
        let stripped = target_memory_key
            .trim()
            .strip_prefix("ws:")
            .unwrap_or(target_memory_key.trim());
        if let Some(sc) = resolve_ws_scope_if_present(state, stripped) {
            return Some(sc);
        }
    }
    let target_key = target_memory_key.trim();
    if target_key.is_empty() {
        return None;
    }
    let graph = state.store.graph();
    if let Some(canon) = graph.resolve_key(target_key) {
        let mem_scope = state
            .store
            .resolve_canonical_scope(&graph.nodes_by_key[canon].scope_id);
        if !mem_scope.is_empty() && !kernel_core::scope::is_scope_filter_keyword(&mem_scope) {
            return Some(mem_scope);
        }
    }
    if let Ok(Some(mem)) = state.store.get_memory(target_key) {
        let mem_scope = state.store.resolve_canonical_scope(&mem.scope_id);
        if !mem_scope.is_empty() && !kernel_core::scope::is_scope_filter_keyword(&mem_scope) {
            return Some(mem_scope);
        }
    }
    if let Some(ws_ref) = target_key.strip_prefix("ws:") {
        if let Some(sc) = resolve_ws_scope_if_present(state, ws_ref) {
            return Some(sc);
        }
    }
    None
}

fn resolve_custom_proposal_scope(
    state: &AppState,
    kind: &str,
    target_memory_key: &str,
    payload: &Value,
    explicit_scope: Option<&str>,
    caller_read_scope: Option<&kernel_core::scope::ScopeFilter>,
) -> std::result::Result<String, kernel_app::common::ControlPlaneError> {
    if let Some(target_scope) = resolve_existing_target_scope(state, kind, target_memory_key, payload)
    {
        if let Some(filter) = caller_read_scope {
            let resolved_filter = state.store.resolve_scope_filter(filter.clone());
            if !resolved_filter.matches(&target_scope) {
                return Err(kernel_app::common::ControlPlaneError::Forbidden(format!(
                    "target '{}' is outside caller scope '{}'",
                    target_memory_key.trim(),
                    resolved_filter.display_label()
                )));
            }
        }
        return Ok(target_scope);
    }
    let fallback_scope = explicit_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
        .map(|s| state.store.resolve_canonical_scope(s))
        .unwrap_or_else(|| kernel_core::branding::DEFAULT_SCOPE_ID.to_string());
    if let Some(filter) = caller_read_scope {
        let resolved_filter = state.store.resolve_scope_filter(filter.clone());
        if !resolved_filter.matches(&fallback_scope) {
            return Err(kernel_app::common::ControlPlaneError::Forbidden(format!(
                "reflection proposal scope is outside caller scope '{}'",
                resolved_filter.display_label()
            )));
        }
    }
    Ok(fallback_scope)
}

pub fn create_custom_proposal(
    state: &AppState,
    actor: ActorRef,
    input: CustomProposalInput,
) -> Result<ReflectionProposal> {
    create_custom_proposal_in_scope(state, actor, None, input)
}

pub fn create_custom_proposal_in_scope(
    state: &AppState,
    actor: ActorRef,
    explicit_scope: Option<&str>,
    input: CustomProposalInput,
) -> Result<ReflectionProposal> {
    create_custom_proposal_checked(state, actor, explicit_scope, None, input)
        .map_err(|e| anyhow::anyhow!("{}", e))
}

fn check_proposal_scope(
    state: &AppState,
    resolved_filter: &kernel_core::scope::ScopeFilter,
    kind: &str,
    label: &str,
    raw_scope: &str,
) -> std::result::Result<(), kernel_app::common::ControlPlaneError> {
    let canon = state.store.resolve_canonical_scope(raw_scope);
    if !resolved_filter.matches(&canon) {
        return Err(kernel_app::common::ControlPlaneError::Forbidden(format!(
            "{kind} '{label}' is outside caller scope '{}'",
            resolved_filter.display_label()
        )));
    }
    Ok(())
}

fn authorize_proposal_entity_ref(
    state: &AppState,
    resolved_filter: &kernel_core::scope::ScopeFilter,
    raw_ref: &str,
) -> std::result::Result<(), kernel_app::common::ControlPlaneError> {
    let g = state.store.graph();
    if let Some(canon_key) = g.resolve_key(raw_ref) {
        if let Some(node) = g.nodes_by_key.get(canon_key) {
            return check_proposal_scope(state, resolved_filter, "memory", raw_ref, &node.scope_id);
        }
    }
    if let Some(mem) = state
        .store
        .get_memory(raw_ref)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        return check_proposal_scope(state, resolved_filter, "memory", raw_ref, &mem.scope_id);
    }
    if let Some(asset) = state
        .store
        .get_asset(raw_ref)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
    {
        return check_proposal_scope(state, resolved_filter, "asset", raw_ref, &asset.scope_id);
    }
    Ok(())
}

fn authorize_proposal_sources(
    state: &AppState,
    resolved_filter: &kernel_core::scope::ScopeFilter,
    source_trace_ids: &[String],
    source_turn_refs: &[String],
) -> std::result::Result<(), kernel_app::common::ControlPlaneError> {
    let resolve = |s: &str| state.store.resolve_canonical_scope(s);
    for raw_tid in source_trace_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(tr) = state
            .store
            .get_recall_trace(raw_tid)
            .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
        {
            let prov = kernel_store::TraceProvenance::from_control_plane_steps(&tr.steps, &resolve);
            if !prov.is_visible_under(resolved_filter, &resolve) {
                return Err(kernel_app::common::ControlPlaneError::Forbidden(format!(
                    "recall trace '{}' is outside caller scope '{}'",
                    raw_tid,
                    resolved_filter.display_label()
                )));
            }
        }
    }
    for raw_turn in source_turn_refs.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(sess) = kernel_app::knowledge::resolve_turn_ref_session(&state.store, raw_turn)
            .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
        {
            if sess.purged {
                return Err(kernel_app::common::ControlPlaneError::Forbidden(format!(
                    "transcript '{}' is outside caller scope '{}'",
                    raw_turn,
                    resolved_filter.display_label()
                )));
            }
            check_proposal_scope(state, resolved_filter, "transcript", raw_turn, &sess.scope_id)?;
        }
    }
    Ok(())
}

fn authorize_proposal_payload_refs(
    state: &AppState,
    resolved_filter: &kernel_core::scope::ScopeFilter,
    input: &CustomProposalInput,
) -> std::result::Result<(), kernel_app::common::ControlPlaneError> {
    if matches!(resolved_filter, kernel_core::scope::ScopeFilter::All) {
        return Ok(());
    }
    let payload = &input.payload;
    let mut lrn_ids: Vec<&str> = input
        .source_learning_ids
        .iter()
        .map(String::as_str)
        .chain(payload.get("learning_id").and_then(Value::as_str))
        .chain(payload.get("dl_id").and_then(Value::as_str))
        .chain(
            payload
                .get("learning_ids")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    lrn_ids.sort_unstable();
    lrn_ids.dedup();
    for lid in lrn_ids {
        if let Some(rec) = state
            .store
            .get_learning(lid)
            .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
        {
            check_proposal_scope(state, resolved_filter, "learning", lid, &rec.scope_id)?;
        }
    }
    authorize_proposal_sources(state, resolved_filter, &input.source_trace_ids, &input.source_turn_refs)?;
    for field in ["dst", "superseded_by"] {
        if let Some(raw_ref) = payload
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            authorize_proposal_entity_ref(state, resolved_filter, raw_ref)?;
        }
    }
    if let Some(raw_target_scope) = payload
        .get("target_scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !kernel_core::scope::is_scope_filter_keyword(s))
    {
        check_proposal_scope(
            state,
            resolved_filter,
            "reflection target",
            "target_scope",
            raw_target_scope,
        )?;
    }
    Ok(())
}

pub fn create_custom_proposal_checked(
    state: &AppState,
    actor: ActorRef,
    explicit_scope: Option<&str>,
    caller_read_scope: Option<&kernel_core::scope::ScopeFilter>,
    input: CustomProposalInput,
) -> std::result::Result<ReflectionProposal, kernel_app::common::ControlPlaneError> {
    let id = format!("prp_{}", new_ulid());
    let now = now_utc_rfc3339();
    let scope_id = resolve_custom_proposal_scope(
        state,
        &input.kind,
        &input.target_memory_key,
        &input.payload,
        explicit_scope,
        caller_read_scope,
    )?;
    if let Some(filter) = caller_read_scope {
        let resolved_filter = state.store.resolve_scope_filter(filter.clone());
        authorize_proposal_payload_refs(state, &resolved_filter, &input)?;
    }
    let CustomProposalInput {
        kind,
        title,
        rationale,
        target_memory_key,
        payload,
        source_trace_ids,
        source_learning_ids,
        source_turn_refs,
        dream_run_id,
    } = input;
    let created = ReflectionProposal {
        id: id.clone(),
        scope_id: scope_id.clone(),
        kind: kind.clone(),
        status: "pending".into(),
        title: title.clone(),
        rationale: rationale.clone(),
        target_memory_key: target_memory_key.clone(),
        payload: payload.clone(),
        source_trace_ids: source_trace_ids.clone(),
        source_learning_ids: source_learning_ids.clone(),
        source_turn_refs: source_turn_refs.clone(),
        dream_run_id: dream_run_id.clone(),
        created_at: now.clone(),
        resolved_at: None,
    };
    let op = kernel_store::MonotonicOp::ReflectionProposalUpsert {
        id: id.clone(),
        kind,
        status: "pending".into(),
        title,
        rationale,
        target_memory_key,
        payload,
        source_trace_ids,
        source_learning_ids,
        source_turn_refs,
        dream_run_id,
        timestamp: now,
    };
    state
        .store
        .append_monotonic_ops(actor, Some(&scope_id), vec![op])
        .map_err(|e| kernel_app::common::ControlPlaneError::from_commit_error(e, Value::Null))?;
    state.emit("reflection_created", &id, None, None);
    Ok(state
        .store
        .get_reflection_proposal(&id)
        .map_err(|e| kernel_app::common::ControlPlaneError::Internal(e.to_string()))?
        .unwrap_or(created))
}
