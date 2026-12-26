mod apply;
mod apply_memory;
mod scan;
mod stale;

use crate::state::AppState;
use anyhow::Result;
use kernel_core::models::{new_ulid, now_utc_rfc3339, ReflectionProposal};
use kernel_core::ops::ActorRef;
use serde_json::Value;

pub use apply::{apply_reflection_proposal, reject_reflection_proposal};
pub use scan::run_reflection_scan;
pub use stale::{
    build_stale_feedback_proposal_op, enqueue_stale_feedback_proposals,
    extract_stale_trace_target_keys,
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

pub fn create_custom_proposal(
    state: &AppState,
    actor: ActorRef,
    input: CustomProposalInput,
) -> Result<ReflectionProposal> {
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
    let id = format!("prp_{}", new_ulid());
    let now = now_utc_rfc3339();
    let created = ReflectionProposal {
        id: id.clone(),
        scope_id: kernel_core::branding::DEFAULT_SCOPE_ID.into(),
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
    state.store.append_monotonic_ops(
        actor,
        None,
        vec![kernel_store::MonotonicOp::ReflectionProposalUpsert {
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
        }],
    )?;
    state.emit("reflection_created", &id, None, None);
    Ok(state
        .store
        .get_reflection_proposal(&id)?
        .unwrap_or(created))
}
