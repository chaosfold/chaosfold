use super::apply_memory::{
    apply_promote_or_merge_memory, apply_promote_scope, apply_prune_memory,
    apply_supersede_memory, apply_update_description_or_stale, resolve_reflection_memory_scope,
};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_app::common::{CallerReadCap, CallerScopeCap, ControlPlaneError, RequestFacts, ScopePreset};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::error::CoreError;
use kernel_core::models::{
    now_utc_rfc3339, EdgeKind, MemoryRecord, MemorySetField, ReflectionProposal,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{RevisionCheck, RevisionTarget};
use std::collections::HashSet;

pub(super) fn cp_err_to_anyhow(err: ControlPlaneError) -> anyhow::Error {
    match err {
        ControlPlaneError::BadRequest(msg) | ControlPlaneError::Unprocessable(msg) => {
            CoreError::Validation(msg).into()
        }
        ControlPlaneError::NotFound(msg) => CoreError::NotFound(msg).into(),
        ControlPlaneError::ConflictMessage(msg) => CoreError::Conflict(msg).into(),
        ControlPlaneError::RevisionConflict {
            expected, actual, ..
        } => CoreError::RevisionConflict { expected, actual }.into(),
        ControlPlaneError::SecretDetected(hits) => CoreError::SecretDetected(hits).into(),
        ControlPlaneError::Forbidden(msg) => CoreError::Forbidden(msg).into(),
        ControlPlaneError::Internal(msg) => anyhow!("{}", msg),
    }
}

pub(super) fn collect_resolved_learning_ids(
    store: &kernel_store::Store,
    prop: &ReflectionProposal,
) -> Result<Vec<String>> {
    let mut raw_refs: Vec<String> = prop.source_learning_ids.clone();
    for key in ["learning_id", "dl_id"] {
        if let Some(id) = prop.payload.get(key).and_then(|x| x.as_str()) {
            raw_refs.push(id.to_string());
        }
    }
    if let Some(arr) = prop.payload.get("learning_ids").and_then(|v| v.as_array()) {
        for item in arr.iter().filter_map(|x| x.as_str()) {
            raw_refs.push(item.to_string());
        }
    }
    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for raw in raw_refs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canonical = store
            .get_learning(trimmed)?
            .map(|l| l.id)
            .unwrap_or_else(|| trimmed.to_string());
        if seen.insert(canonical.clone()) {
            resolved.push(canonical);
        }
    }
    Ok(resolved)
}

fn ensure_proposal_accessible(
    store: &kernel_store::Store,
    auth_cap: &CallerReadCap,
    prop: &ReflectionProposal,
) -> Result<()> {
    auth_cap
        .ensure_entity_in_scope(store, "reflection proposal", &prop.id, &prop.scope_id)
        .map_err(cp_err_to_anyhow)?;
    if !kernel_app::knowledge::is_reflection_proposal_visible(store, auth_cap.filter(), prop) {
        return Err(cp_err_to_anyhow(
            kernel_app::common::ControlPlaneError::Forbidden(format!(
                "reflection proposal '{}' is outside caller scope '{}'",
                prop.id,
                auth_cap.filter().display_label()
            )),
        ));
    }
    Ok(())
}

pub(super) fn build_authorized_learning_status_op(
    store: &kernel_store::Store,
    auth_cap: &CallerReadCap,
    proposal_id: &str,
    id: &str,
    target_status: &str,
    add_promoted: &[String],
) -> Result<(OpPayload, RevisionCheck)> {
    if let Some(rec) = store.get_learning(id)? {
        auth_cap
            .ensure_entity_in_scope(store, "reflection proposal", proposal_id, &rec.scope_id)
            .map_err(cp_err_to_anyhow)?;
        return Ok(kernel_app::knowledge::build_learning_status_op_from_record(
            &rec,
            target_status,
            add_promoted,
        ));
    }
    kernel_app::knowledge::build_conditional_learning_status_op(
        store,
        id,
        target_status,
        add_promoted,
    )
    .map_err(cp_err_to_anyhow)
}

fn unscoped_read_cap(store: &kernel_store::Store) -> Result<CallerReadCap> {
    let cap = CallerScopeCap::derive(
        store,
        &RequestFacts::default(),
        ScopePreset::CollectionRead,
        None,
    )
    .map_err(cp_err_to_anyhow)?;
    Ok(cap.read_cap().clone())
}

/// Scope-authorized rejection of a reflection proposal: authorizes the proposal and
/// every source learning to be archived inside the CAS transaction before status checks.
pub fn reject_reflection_proposal_with_cap(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
    archive_sources: bool,
    auth_cap: &CallerReadCap,
) -> Result<Vec<String>> {
    let archived_ids = kernel_app::common::commit_with_implicit_cas(None, |_| {
        let Some(prop) = state.store.get_reflection_proposal(proposal_id)? else {
            return Err(
                CoreError::NotFound(format!("reflection proposal not found: {}", proposal_id))
                    .into(),
            );
        };
        ensure_proposal_accessible(&state.store, auth_cap, &prop)?;
        if prop.status != "pending" {
            return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                target: proposal_id.to_string(),
                expected: "pending".into(),
                actual: prop.status,
            }));
        }
        let mut ops = vec![OpPayload::ReflectionProposalResolve {
            id: proposal_id.to_string(),
            status: "rejected".into(),
            timestamp: now_utc_rfc3339(),
        }];
        let mut rev_checks = vec![RevisionCheck {
            target: RevisionTarget::ReflectionProposalStatus {
                id: proposal_id.to_string(),
            },
            expected_revision: "pending".into(),
        }];
        if archive_sources {
            for canonical_id in collect_resolved_learning_ids(&state.store, &prop)? {
                if let Some(lrn) = state.store.get_learning(&canonical_id)? {
                    auth_cap
                        .ensure_entity_in_scope(
                            &state.store,
                            "reflection proposal",
                            &prop.id,
                            &lrn.scope_id,
                        )
                        .map_err(cp_err_to_anyhow)?;
                    if lrn.status != "archived" {
                        let (op, chk) = kernel_app::knowledge::build_learning_status_op_from_record(
                            &lrn,
                            "archived",
                            &[],
                        );
                        rev_checks.push(chk);
                        ops.push(op);
                    }
                }
            }
        }
        let outcome = state.store.commit_ops_checked_many_with_outcome(
            actor.clone(),
            None,
            ops,
            &rev_checks,
        )?;
        let committed_archived: Vec<String> = outcome
            .learning_outcomes
            .into_iter()
            .filter(|o| o.changed)
            .map(|o| o.canonical_id)
            .collect();
        Ok(committed_archived)
    })?;
    state.emit("reflection_rejected", proposal_id, None, None);
    for id in &archived_ids {
        state.emit("learning_updated", id, None, None);
    }
    Ok(archived_ids)
}

/// Reject a reflection proposal and optionally archive its source learnings atomically via OpLog.
/// Enforces transactional `pending` status CAS and Learning state CAS.
pub fn reject_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
    archive_sources: bool,
) -> Result<Vec<String>> {
    let all_cap = unscoped_read_cap(&state.store)?;
    reject_reflection_proposal_with_cap(state, actor, proposal_id, archive_sources, &all_cap)
}

fn apply_add_alias(
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = existing else {
        return Err(
            CoreError::Validation(format!("target memory not found for add_alias: {}", key)).into(),
        );
    };
    rev_checks.push(RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    });
    if let Some(arr) = prop.payload.get("aliases").and_then(|v| v.as_array()) {
        for a in arr.iter().filter_map(|x| x.as_str()) {
            if !a.trim().is_empty() {
                ops.push(OpPayload::MemorySetAdd {
                    memory_id: mem.id.clone(),
                    field: MemorySetField::Aliases,
                    value: a.trim().to_string(),
                });
            }
        }
    }
    Ok(())
}

fn apply_add_edge(
    state: &AppState,
    auth_cap: &CallerReadCap,
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let edge_kind_str = match prop.payload.get("kind") {
        None | Some(serde_json::Value::Null) => "load_next",
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(other) => {
            return Err(CoreError::Validation(format!(
                "invalid non-string edge kind '{}' for add_edge",
                other
            ))
            .into());
        }
    };
    let Some(kind) = EdgeKind::parse(edge_kind_str) else {
        return Err(CoreError::Validation(format!(
            "invalid edge kind '{}' for add_edge",
            edge_kind_str
        ))
        .into());
    };
    let dst = prop
        .payload
        .get("dst")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .unwrap_or("");
    if key.trim().is_empty() || dst.is_empty() {
        return Err(CoreError::Validation(
            "add_edge requires non-empty target_memory_key and payload.dst".into(),
        )
        .into());
    }
    let Some(mem) = existing else {
        return Err(
            CoreError::Validation(format!("target memory not found for add_edge: {}", key)).into(),
        );
    };
    rev_checks.push(RevisionCheck {
        target: RevisionTarget::Memory(mem.key.clone()),
        expected_revision: mem.revision.clone(),
    });
    let g = state.store.graph();
    let resolved_dst = g.resolve_key(dst).unwrap_or(dst);
    if let Some(dst_mem) = state.store.get_memory(resolved_dst)? {
        auth_cap
            .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &dst_mem.scope_id)
            .map_err(cp_err_to_anyhow)?;
        rev_checks.push(RevisionCheck {
            target: RevisionTarget::Memory(dst_mem.key.clone()),
            expected_revision: dst_mem.revision.clone(),
        });
    } else if let Some(dst_asset) = state.store.get_asset(dst)? {
        auth_cap
            .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &dst_asset.scope_id)
            .map_err(cp_err_to_anyhow)?;
        rev_checks.push(RevisionCheck {
            target: RevisionTarget::Asset(dst_asset.id.clone()),
            expected_revision: dst_asset.revision.clone(),
        });
    }
    if !kernel_app::knowledge::push_canonical_edge_add(&g, &state.store, &mem.key, kind, dst, ops) {
        return Err(CoreError::Validation(format!(
            "add_edge rejected self-pointing or empty edge '{}' -> '{}'",
            mem.key, dst
        ))
        .into());
    }
    Ok(())
}

#[derive(Default)]
struct ReflectionApplyReceipt {
    applied_now: bool,
    mutated_memory_keys: Vec<String>,
    mutated_workstream_id: Option<String>,
    mutated_learning_ids: Vec<String>,
}

struct ReflectionApplyPlan {
    scoped_ops: Vec<(String, OpPayload)>,
    rev_checks: Vec<RevisionCheck>,
}

fn build_receipt_from_ops(
    scoped_ops: &[(String, OpPayload)],
    graph: &kernel_store::graph::MemoryGraph,
    target_memory_key: &str,
) -> ReflectionApplyReceipt {
    let mut receipt = ReflectionApplyReceipt {
        applied_now: true,
        ..Default::default()
    };
    let mut planned_id_to_key: std::collections::HashMap<&str, &str> =
        std::collections::HashMap::new();
    for (_, op) in scoped_ops {
        if let OpPayload::MemoryUpsert { id, key, .. } = op {
            planned_id_to_key.insert(id.as_str(), key.as_str());
        }
    }
    let mut seen_mem = HashSet::new();
    let mut seen_lrn = HashSet::new();
    for (_, op) in scoped_ops {
        match op {
            OpPayload::MemoryUpsert { key, .. } => {
                if seen_mem.insert(key.clone()) {
                    receipt.mutated_memory_keys.push(key.clone());
                }
            }
            OpPayload::MemorySetAdd { memory_id, .. } => {
                let resolved = planned_id_to_key
                    .get(memory_id.as_str())
                    .copied()
                    .or_else(|| graph.id_to_key.get(memory_id.as_str()).map(String::as_str))
                    .or_else(|| graph.resolve_key(target_memory_key))
                    .unwrap_or(target_memory_key);
                if !resolved.is_empty() && seen_mem.insert(resolved.to_string()) {
                    receipt.mutated_memory_keys.push(resolved.to_string());
                }
            }
            OpPayload::EdgeAdd { src_id, .. } => {
                let resolved = graph.resolve_key(src_id).unwrap_or(src_id.as_str());
                if seen_mem.insert(resolved.to_string()) {
                    receipt.mutated_memory_keys.push(resolved.to_string());
                }
            }
            OpPayload::WorkstreamUpsert { id, .. } => {
                receipt.mutated_workstream_id = Some(id.clone());
            }
            OpPayload::LearningUpdateStatus { id, .. } => {
                if seen_lrn.insert(id.clone()) {
                    receipt.mutated_learning_ids.push(id.clone());
                }
            }
            _ => {}
        }
    }
    receipt
}

fn apply_update_ws_cautions(
    state: &AppState,
    auth_cap: &CallerReadCap,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    plan: &mut ReflectionApplyPlan,
) -> Result<()> {
    let raw_ws = prop
        .payload
        .get("workstream_slug")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| key.strip_prefix("ws:").unwrap_or(key).trim());
    let Some(ws) = state.store.get_workstream_by_id_or_slug(raw_ws)? else {
        return Err(CoreError::Validation(format!(
            "target workstream not found for update_ws_cautions: {}",
            raw_ws
        ))
        .into());
    };
    auth_cap
        .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &ws.scope_id)
        .map_err(cp_err_to_anyhow)?;
    let cautions_arr = prop
        .payload
        .get("cautions")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            CoreError::Validation(
                "payload.cautions array is required for update_ws_cautions".into(),
            )
        })?;
    let mut next_raw = Vec::with_capacity(cautions_arr.len());
    for entry in cautions_arr {
        let Some(s) = entry.as_str() else {
            return Err(CoreError::Validation(
                "every element of payload.cautions must be a string".into(),
            )
            .into());
        };
        next_raw.push(s.to_string());
    }
    let cautions = kernel_core::models::normalize_workstream_cautions(next_raw);
    let ws_scope = ws.scope_id.clone();
    plan.rev_checks.push(RevisionCheck {
        target: RevisionTarget::Workstream(ws.id.clone()),
        expected_revision: ws.revision.clone(),
    });
    let ws_slug = ws.slug.clone();
    plan.scoped_ops.push((
        ws_scope.clone(),
        kernel_app::workstream::build_ws_cautions_update_op(ws, cautions, now.to_string()),
    ));
    for resolved_id in collect_resolved_learning_ids(&state.store, prop)? {
        let (op, chk) = build_authorized_learning_status_op(
            &state.store,
            auth_cap,
            &prop.id,
            &resolved_id,
            "promoted",
            &[format!("ws:{}", ws_slug)],
        )?;
        plan.rev_checks.push(chk);
        plan.scoped_ops.push((ws_scope.clone(), op));
    }
    Ok(())
}

fn apply_archive_learning(
    state: &AppState,
    auth_cap: &CallerReadCap,
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let resolved_ids = collect_resolved_learning_ids(&state.store, prop)?;
    if resolved_ids.is_empty() {
        return Err(CoreError::Validation(
            "archive_learning requires at least one learning id in source_learning_ids or payload"
                .into(),
        )
        .into());
    }
    for canonical_id in resolved_ids {
        let (op, chk) = build_authorized_learning_status_op(
            &state.store,
            auth_cap,
            &prop.id,
            &canonical_id,
            "archived",
            &[],
        )?;
        rev_checks.push(chk);
        ops.push(op);
    }
    Ok(())
}

fn resolve_and_authorize_proposal_memory(
    state: &AppState,
    auth_cap: &CallerReadCap,
    key: &str,
    prop: &ReflectionProposal,
) -> Result<(Option<MemoryRecord>, String)> {
    let existing = if prop.kind == "archive_learning" {
        None
    } else {
        state.store.get_memory(key)?
    };
    if let Some(ref mem) = existing {
        auth_cap
            .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &mem.scope_id)
            .map_err(cp_err_to_anyhow)?;
    }
    let scope = resolve_reflection_memory_scope(state, prop, existing.as_ref())?;
    if prop.kind != "archive_learning" {
        auth_cap
            .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &scope)
            .map_err(cp_err_to_anyhow)?;
    }
    Ok((existing, scope))
}

fn apply_memory_or_learning_proposal(
    state: &AppState,
    auth_cap: &CallerReadCap,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    plan: &mut ReflectionApplyPlan,
) -> Result<String> {
    let (existing, scope) = resolve_and_authorize_proposal_memory(state, auth_cap, key, prop)?;
    let mut ops = Vec::new();
    match prop.kind.as_str() {
        "add_alias" => apply_add_alias(existing.as_ref(), key, prop, &mut ops, &mut plan.rev_checks)?,
        "add_edge" => {
            apply_add_edge(state, auth_cap, existing.as_ref(), key, prop, &mut ops, &mut plan.rev_checks)?
        }
        "update_description" | "fix_stale" => apply_update_description_or_stale(
            state,
            existing.as_ref(),
            key,
            prop,
            now,
            &mut ops,
            &mut plan.rev_checks,
        )?,
        "promote_learning" | "merge_memory" => apply_promote_or_merge_memory(
            state,
            auth_cap,
            existing.as_ref(),
            key,
            prop,
            now,
            &mut ops,
            &mut plan.rev_checks,
        )?,
        "supersede_memory" => apply_supersede_memory(
            state,
            auth_cap,
            existing.as_ref(),
            key,
            prop,
            now,
            &mut ops,
            &mut plan.rev_checks,
        )?,
        "prune_memory" => apply_prune_memory(
            state,
            existing.as_ref(),
            key,
            prop,
            now,
            &mut ops,
            &mut plan.rev_checks,
        )?,
        "archive_learning" => {
            apply_archive_learning(state, auth_cap, prop, &mut ops, &mut plan.rev_checks)?
        }
        other => {
            return Err(CoreError::Validation(format!(
                "unsupported reflection proposal kind: {}",
                other
            ))
            .into());
        }
    }
    plan.scoped_ops
        .extend(ops.into_iter().map(|op| (scope.clone(), op)));
    Ok(scope)
}

fn build_reflection_apply_plan(
    state: &AppState,
    auth_cap: &CallerReadCap,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<ReflectionApplyPlan> {
    let key = prop.target_memory_key.trim();
    let mut plan = ReflectionApplyPlan {
        scoped_ops: Vec::new(),
        rev_checks: vec![RevisionCheck {
            target: RevisionTarget::ReflectionProposalStatus {
                id: prop.id.clone(),
            },
            expected_revision: "pending".into(),
        }],
    };
    let resolve_scope = match prop.kind.as_str() {
        "promote_scope" => {
            plan.scoped_ops.push(apply_promote_scope(
                state,
                auth_cap,
                key,
                prop,
                now,
                &mut plan.rev_checks,
            )?);
            DEFAULT_SCOPE_ID.to_string()
        }
        "update_ws_cautions" => {
            apply_update_ws_cautions(state, auth_cap, key, prop, now, &mut plan)?;
            DEFAULT_SCOPE_ID.to_string()
        }
        _ => apply_memory_or_learning_proposal(state, auth_cap, key, prop, now, &mut plan)?,
    };
    plan.scoped_ops.push((
        resolve_scope,
        OpPayload::ReflectionProposalResolve {
            id: prop.id.clone(),
            status: "applied".into(),
            timestamp: now.to_string(),
        },
    ));
    Ok(plan)
}

fn commit_reflection_apply_with_cas(
    state: &AppState,
    actor: &ActorRef,
    proposal_id: &str,
    auth_cap: &CallerReadCap,
    now: &str,
) -> Result<ReflectionApplyReceipt> {
    kernel_app::common::commit_with_implicit_cas(None, |_| {
        let fresh_prop = state
            .store
            .get_reflection_proposal(proposal_id)?
            .ok_or_else(|| {
                CoreError::Validation(format!("reflection proposal not found: {}", proposal_id))
            })?;
        ensure_proposal_accessible(&state.store, auth_cap, &fresh_prop)?;
        if fresh_prop.status == "applied" {
            return Ok(ReflectionApplyReceipt::default());
        }
        if fresh_prop.status != "pending" {
            return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                target: proposal_id.to_string(),
                expected: "pending".into(),
                actual: fresh_prop.status,
            }));
        }
        let plan = build_reflection_apply_plan(state, auth_cap, &fresh_prop, now)?;
        let g = state.store.graph();
        let mut receipt = build_receipt_from_ops(&plan.scoped_ops, &g, &fresh_prop.target_memory_key);
        let outcome = state.store.commit_scoped_ops_checked_many_with_outcome(
            actor.clone(),
            plan.scoped_ops,
            &plan.rev_checks,
        )?;
        receipt.mutated_learning_ids = outcome
            .learning_outcomes
            .into_iter()
            .filter(|o| o.changed)
            .map(|o| o.canonical_id)
            .collect();
        Ok(receipt)
    })
}

fn authorize_and_check_proposal_status(
    state: &AppState,
    auth_cap: &CallerReadCap,
    proposal_id: &str,
    prop: &ReflectionProposal,
) -> Result<bool> {
    ensure_proposal_accessible(&state.store, auth_cap, prop)?;
    if prop.status == "applied" {
        return Ok(true);
    }
    if prop.status != "pending" {
        return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
            target: proposal_id.to_string(),
            expected: "pending".into(),
            actual: prop.status.clone(),
        }));
    }
    Ok(false)
}

/// Scope-authorized application of a ReflectionProposal into the Memory Graph + marking it applied.
pub async fn apply_reflection_proposal_with_cap(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
    auth_cap: &CallerReadCap,
) -> Result<ReflectionProposal> {
    let Some(mut prop) = state.store.get_reflection_proposal(proposal_id)? else {
        return Err(
            CoreError::Validation(format!("reflection proposal not found: {}", proposal_id)).into(),
        );
    };
    if authorize_and_check_proposal_status(state, auth_cap, proposal_id, &prop)? {
        return Ok(prop);
    }
    let _ws_guard = if prop.kind == "update_ws_cautions" {
        let guard = state.ws_write_lock.lock().await;
        if let Some(fresh) = state.store.get_reflection_proposal(proposal_id)? {
            prop = fresh;
            if authorize_and_check_proposal_status(state, auth_cap, proposal_id, &prop)? {
                return Ok(prop);
            }
        }
        Some(guard)
    } else {
        None
    };

    let actor = ActorRef {
        kind: if prop.dream_run_id.is_some() {
            "dream".into()
        } else {
            "reflect".into()
        },
        client: actor.client,
        session_id: actor.session_id,
    };
    let now = now_utc_rfc3339();
    let receipt = commit_reflection_apply_with_cas(state, &actor, proposal_id, auth_cap, &now)?;
    drop(_ws_guard);

    if receipt.applied_now {
        if let Some(ws_id) = receipt.mutated_workstream_id {
            state.emit("workstream_updated", &ws_id, Some(ws_id.clone()), None);
        }
        state.emit("reflection_applied", &prop.id, None, None);
        for mem_key in &receipt.mutated_memory_keys {
            state.emit("memory_upserted", mem_key, None, None);
        }
        for lrn_id in &receipt.mutated_learning_ids {
            state.emit("learning_updated", lrn_id, None, None);
        }
    }

    Ok(state
        .store
        .get_reflection_proposal(&prop.id)?
        .unwrap_or(prop))
}

/// Deterministically apply a ReflectionProposal into the Memory Graph + mark it applied in one atomic OpLog batch.
pub async fn apply_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
) -> Result<ReflectionProposal> {
    let all_cap = unscoped_read_cap(&state.store)?;
    apply_reflection_proposal_with_cap(state, actor, proposal_id, &all_cap).await
}
