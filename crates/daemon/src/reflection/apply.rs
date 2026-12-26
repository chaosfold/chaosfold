use super::apply_memory::{
    apply_promote_or_merge_memory, apply_promote_scope, apply_prune_memory, apply_supersede_memory,
};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::models::{now_utc_rfc3339, EdgeKind, MemorySetField, ReflectionProposal};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{RevisionCheck, RevisionTarget};
use std::collections::HashSet;

pub(super) fn collect_resolved_learning_ids(
    store: &kernel_store::Store,
    prop: &ReflectionProposal,
) -> Result<Vec<String>> {
    let mut raw_refs: Vec<String> = prop.source_learning_ids.clone();
    if let Some(id) = prop.payload.get("learning_id").and_then(|x| x.as_str()) {
        raw_refs.push(id.to_string());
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

pub(super) fn build_conditional_learning_status_op(
    store: &kernel_store::Store,
    id: &str,
    target_status: &str,
    add_promoted: &[String],
) -> Result<(OpPayload, RevisionCheck)> {
    kernel_app::knowledge::build_conditional_learning_status_op(
        store,
        id,
        target_status,
        add_promoted,
    )
    .map_err(|e| anyhow!("{}", e))
}

/// Reject a reflection proposal and optionally archive its source learnings atomically via OpLog.
/// Enforces transactional `pending` status CAS (`P1-06`) and Learning state CAS (`P1-05`).
pub fn reject_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
    archive_sources: bool,
) -> Result<Vec<String>> {
    let archived_ids = kernel_app::common::commit_with_implicit_cas(None, |_| {
        let Some(prop) = state.store.get_reflection_proposal(proposal_id)? else {
            return Err(anyhow!("reflection proposal not found: {}", proposal_id));
        };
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
        let mut archived_ids = Vec::new();
        if archive_sources {
            for canonical_id in collect_resolved_learning_ids(&state.store, &prop)? {
                if let Some(lrn) = state.store.get_learning(&canonical_id)? {
                    if lrn.status != "archived" {
                        let (op, chk) = build_conditional_learning_status_op(
                            &state.store,
                            &lrn.id,
                            "archived",
                            &[],
                        )?;
                        rev_checks.push(chk);
                        ops.push(op);
                        archived_ids.push(lrn.id);
                    }
                }
            }
        }
        state
            .store
            .commit_ops_checked_many(actor.clone(), None, ops, &rev_checks)?;
        Ok(archived_ids)
    })?;
    state.emit("reflection_rejected", proposal_id, None, None);
    for id in &archived_ids {
        state.emit("learning_updated", id, None, None);
    }
    Ok(archived_ids)
}

fn apply_add_alias(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
) -> Result<()> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(anyhow!("target memory not found for add_alias: {}", key));
    };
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
    key: &str,
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
) {
    let edge_kind_str = prop
        .payload
        .get("kind")
        .and_then(|x| x.as_str())
        .unwrap_or("load_next");
    let dst = prop
        .payload
        .get("dst")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if let (Some(kind), false) = (EdgeKind::parse(edge_kind_str), dst.is_empty()) {
        let g = state.store.graph();
        kernel_app::knowledge::push_canonical_edge_add(&g, &state.store, key, kind, dst, ops);
    }
}

fn apply_update_description_or_stale(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(anyhow!("target memory not found: {}", key));
    };
    let (op, chk) = kernel_app::knowledge::build_reflection_update_description_op(
        &state.store,
        &mem,
        prop,
        now,
    )
    .map_err(|e| anyhow!("{}", e))?;
    rev_checks.push(chk);
    ops.push(op);
    Ok(())
}

struct ReflectionApplyPlan {
    scoped_ops: Vec<(String, OpPayload)>,
    rev_checks: Vec<RevisionCheck>,
    emitted_ws_id: Option<String>,
}

fn apply_update_ws_cautions(
    state: &AppState,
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
        return Err(anyhow!(
            "target workstream not found for update_ws_cautions: {}",
            raw_ws
        ));
    };
    let next_raw: Vec<String> = prop
        .payload
        .get("cautions")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("payload.cautions array is required for update_ws_cautions"))?
        .iter()
        .filter_map(|x| x.as_str().map(ToString::to_string))
        .collect();
    let cautions = kernel_core::models::normalize_workstream_cautions(next_raw);
    let ws_scope = ws.scope_id.clone();
    plan.rev_checks.push(RevisionCheck {
        target: RevisionTarget::Workstream(ws.id.clone()),
        expected_revision: ws.revision.clone(),
    });
    plan.emitted_ws_id = Some(ws.id.clone());
    let ws_slug = ws.slug.clone();
    plan.scoped_ops.push((
        ws_scope.clone(),
        kernel_app::workstream::build_ws_cautions_update_op(ws, cautions, now.to_string()),
    ));
    for resolved_id in collect_resolved_learning_ids(&state.store, prop)? {
        let (op, chk) = build_conditional_learning_status_op(
            &state.store,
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
    prop: &ReflectionProposal,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let resolved_ids = collect_resolved_learning_ids(&state.store, prop)?;
    if resolved_ids.is_empty() {
        return Err(anyhow!(
            "archive_learning requires at least one learning id in source_learning_ids or payload"
        ));
    }
    for canonical_id in resolved_ids {
        let (op, chk) =
            build_conditional_learning_status_op(&state.store, &canonical_id, "archived", &[])?;
        rev_checks.push(chk);
        ops.push(op);
    }
    Ok(())
}

fn apply_memory_or_learning_proposal(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    plan: &mut ReflectionApplyPlan,
) -> Result<String> {
    let scope = if prop.kind == "archive_learning" {
        DEFAULT_SCOPE_ID.to_string()
    } else {
        state
            .store
            .get_memory(key)?
            .map(|m| m.scope_id)
            .unwrap_or_else(|| DEFAULT_SCOPE_ID.to_string())
    };
    let mut ops = Vec::new();
    match prop.kind.as_str() {
        "add_alias" => apply_add_alias(state, key, prop, &mut ops)?,
        "add_edge" => apply_add_edge(state, key, prop, &mut ops),
        "update_description" | "fix_stale" => {
            apply_update_description_or_stale(state, key, prop, now, &mut ops, &mut plan.rev_checks)?
        }
        "promote_learning" | "merge_memory" => {
            apply_promote_or_merge_memory(state, key, prop, now, &mut ops, &mut plan.rev_checks)?
        }
        "supersede_memory" => {
            apply_supersede_memory(state, key, prop, now, &mut ops, &mut plan.rev_checks)?
        }
        "prune_memory" => apply_prune_memory(state, key, prop, now, &mut ops, &mut plan.rev_checks)?,
        "archive_learning" => apply_archive_learning(state, prop, &mut ops, &mut plan.rev_checks)?,
        other => return Err(anyhow!("unsupported reflection proposal kind: {}", other)),
    }
    plan.scoped_ops
        .extend(ops.into_iter().map(|op| (scope.clone(), op)));
    Ok(scope)
}

fn build_reflection_apply_plan(
    state: &AppState,
    prop: &ReflectionProposal,
    now: &str,
) -> Result<ReflectionApplyPlan> {
    let key = &prop.target_memory_key;
    let mut plan = ReflectionApplyPlan {
        scoped_ops: Vec::new(),
        rev_checks: vec![RevisionCheck {
            target: RevisionTarget::ReflectionProposalStatus {
                id: prop.id.clone(),
            },
            expected_revision: "pending".into(),
        }],
        emitted_ws_id: None,
    };
    let resolve_scope = match prop.kind.as_str() {
        "promote_scope" => {
            plan.scoped_ops
                .push(apply_promote_scope(state, key, prop, now, &mut plan.rev_checks)?);
            DEFAULT_SCOPE_ID.to_string()
        }
        "update_ws_cautions" => {
            apply_update_ws_cautions(state, key, prop, now, &mut plan)?;
            DEFAULT_SCOPE_ID.to_string()
        }
        _ => apply_memory_or_learning_proposal(state, key, prop, now, &mut plan)?,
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
    now: &str,
) -> Result<Option<String>> {
    kernel_app::common::commit_with_implicit_cas(None, |_| {
        let fresh_prop = state
            .store
            .get_reflection_proposal(proposal_id)?
            .ok_or_else(|| anyhow!("reflection proposal not found: {}", proposal_id))?;
        if fresh_prop.status == "applied" {
            return Ok(None);
        }
        if fresh_prop.status != "pending" {
            return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                target: proposal_id.to_string(),
                expected: "pending".into(),
                actual: fresh_prop.status,
            }));
        }
        let plan = build_reflection_apply_plan(state, &fresh_prop, now)?;
        state.store.commit_scoped_ops_checked_many(
            actor.clone(),
            plan.scoped_ops,
            &plan.rev_checks,
        )?;
        Ok(plan.emitted_ws_id)
    })
}

/// Deterministically apply a ReflectionProposal into the Memory Graph + mark it applied in one atomic OpLog batch.
pub async fn apply_reflection_proposal(
    state: &AppState,
    actor: ActorRef,
    proposal_id: &str,
) -> Result<ReflectionProposal> {
    let Some(mut prop) = state.store.get_reflection_proposal(proposal_id)? else {
        return Err(anyhow!("reflection proposal not found: {}", proposal_id));
    };
    if prop.status == "applied" {
        return Ok(prop);
    }
    if prop.status != "pending" {
        return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
            target: proposal_id.to_string(),
            expected: "pending".into(),
            actual: prop.status,
        }));
    }

    let _ws_guard = if prop.kind == "update_ws_cautions" {
        let guard = state.ws_write_lock.lock().await;
        if let Some(fresh) = state.store.get_reflection_proposal(proposal_id)? {
            prop = fresh;
            if prop.status == "applied" {
                return Ok(prop);
            }
            if prop.status != "pending" {
                return Err(anyhow::Error::new(kernel_store::RevisionConflictError {
                    target: proposal_id.to_string(),
                    expected: "pending".into(),
                    actual: prop.status,
                }));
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
    let emitted_ws_id = commit_reflection_apply_with_cas(state, &actor, proposal_id, &now)?;
    drop(_ws_guard);

    if let Some(ws_id) = emitted_ws_id {
        state.emit("workstream_updated", &ws_id, Some(ws_id.clone()), None);
    }
    state.emit("reflection_applied", &prop.id, None, None);
    state.emit("memory_upserted", &prop.target_memory_key, None, None);

    Ok(state
        .store
        .get_reflection_proposal(&prop.id)?
        .unwrap_or(prop))
}
