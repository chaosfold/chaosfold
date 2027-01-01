use super::apply::{build_authorized_learning_status_op, collect_resolved_learning_ids, cp_err_to_anyhow};
use crate::state::AppState;
use anyhow::Result;
use kernel_app::common::{CallerReadCap, WriteScopeTarget};
use kernel_app::knowledge::{
    build_reflection_promote_or_merge_op, build_reflection_promote_scope_op,
    build_reflection_prune_op, build_reflection_supersede_op,
    build_reflection_update_description_op, push_canonical_edge_add,
};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::error::CoreError;
use kernel_core::models::{EdgeKind, MemoryRecord, MemorySetField, ReflectionProposal};
use kernel_core::ops::OpPayload;
use kernel_store::{RevisionCheck, RevisionTarget};

pub(super) fn resolve_reflection_memory_scope(
    state: &AppState,
    prop: &ReflectionProposal,
    existing: Option<&MemoryRecord>,
) -> Result<String> {
    if prop.kind == "archive_learning" {
        return Ok(DEFAULT_SCOPE_ID.to_string());
    }
    let candidate = existing
        .map(|m| m.scope_id.as_str())
        .unwrap_or(prop.scope_id.as_str());
    Ok(WriteScopeTarget::from_candidate_or_fallback(
        &state.store,
        Some(candidate),
        DEFAULT_SCOPE_ID,
    )
    .map_err(cp_err_to_anyhow)?
    .into_string())
}

pub(super) fn apply_update_description_or_stale(
    state: &AppState,
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = existing else {
        return Err(CoreError::Validation(format!("target memory not found: {}", key)).into());
    };
    let (op, chk) = build_reflection_update_description_op(&state.store, mem, prop, now)
        .map_err(cp_err_to_anyhow)?;
    rev_checks.push(chk);
    ops.push(op);
    Ok(())
}

pub(super) fn apply_promote_or_merge_memory(
    state: &AppState,
    auth_cap: &CallerReadCap,
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let (mem_id, canonical_key, upsert_op, chk) =
        build_reflection_promote_or_merge_op(&state.store, key, existing, prop, now)
            .map_err(cp_err_to_anyhow)?;
    rev_checks.push(chk);
    ops.push(upsert_op);

    if let Some(arr) = prop.payload.get("aliases").and_then(|v| v.as_array()) {
        for a in arr.iter().filter_map(|x| x.as_str()) {
            ops.push(OpPayload::MemorySetAdd {
                memory_id: mem_id.clone(),
                field: MemorySetField::Aliases,
                value: a.to_string(),
            });
        }
    }
    for dl in &prop.source_learning_ids {
        ops.push(OpPayload::MemorySetAdd {
            memory_id: mem_id.clone(),
            field: MemorySetField::SourceLearningIds,
            value: dl.clone(),
        });
    }
    for canonical_id in collect_resolved_learning_ids(&state.store, prop)? {
        let (op, chk) = build_authorized_learning_status_op(
            &state.store,
            auth_cap,
            &prop.id,
            &canonical_id,
            "promoted",
            &[canonical_key.clone()],
        )?;
        rev_checks.push(chk);
        ops.push(op);
    }
    Ok(())
}

pub(super) fn apply_supersede_memory(
    state: &AppState,
    auth_cap: &CallerReadCap,
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = existing else {
        return Err(CoreError::Validation(format!(
            "target memory not found for supersede_memory: {}",
            key
        ))
        .into());
    };
    let superseded_by = prop
        .payload
        .get("superseded_by")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::Validation("payload.superseded_by is required for supersede_memory".into())
        })?;
    let g = state.store.graph();
    let resolved_repl = g.resolve_key(superseded_by).unwrap_or(superseded_by);
    let Some(repl) = state.store.get_memory(resolved_repl)? else {
        return Err(CoreError::Validation(format!(
            "replacement memory not found for supersede_memory: {}",
            superseded_by
        ))
        .into());
    };
    auth_cap
        .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &repl.scope_id)
        .map_err(cp_err_to_anyhow)?;
    if repl.key == mem.key {
        return Err(CoreError::Validation(format!(
            "supersede_memory cannot supersede '{}' with itself",
            mem.key
        ))
        .into());
    }
    rev_checks.push(RevisionCheck {
        target: RevisionTarget::Memory(repl.key.clone()),
        expected_revision: repl.revision.clone(),
    });
    let (upsert_op, chk) =
        build_reflection_supersede_op(&state.store, mem, &repl.key, prop, now)
            .map_err(cp_err_to_anyhow)?;
    rev_checks.push(chk);
    ops.push(upsert_op);
    if !push_canonical_edge_add(
        &g,
        &state.store,
        &repl.key,
        EdgeKind::Supersedes,
        &mem.key,
        ops,
    ) {
        return Err(CoreError::Validation(format!(
            "supersede_memory rejected invalid edge '{}' -> '{}'",
            repl.key, mem.key
        ))
        .into());
    }
    Ok(())
}

pub(super) fn apply_prune_memory(
    state: &AppState,
    existing: Option<&MemoryRecord>,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = existing else {
        return Err(
            CoreError::Validation(format!("target memory not found for prune_memory: {}", key))
                .into(),
        );
    };
    let (upsert_op, chk) =
        build_reflection_prune_op(&state.store, mem, prop, now).map_err(cp_err_to_anyhow)?;
    rev_checks.push(chk);
    ops.push(upsert_op);
    Ok(())
}

pub(super) fn apply_promote_scope(
    state: &AppState,
    auth_cap: &CallerReadCap,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<(String, OpPayload)> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(CoreError::Validation(format!(
            "target memory not found for promote_scope: {}",
            key
        ))
        .into());
    };
    auth_cap
        .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &mem.scope_id)
        .map_err(cp_err_to_anyhow)?;
    let (target_scope, upsert_op, chk) =
        build_reflection_promote_scope_op(&state.store, &mem, prop, now)
            .map_err(cp_err_to_anyhow)?;
    auth_cap
        .ensure_entity_in_scope(&state.store, "reflection proposal", &prop.id, &target_scope)
        .map_err(cp_err_to_anyhow)?;
    rev_checks.push(chk);
    Ok((target_scope, upsert_op))
}
