use super::apply::collect_resolved_learning_ids;
use crate::state::AppState;
use anyhow::{anyhow, Result};
use kernel_app::knowledge::{
    build_reflection_promote_or_merge_op, build_reflection_promote_scope_op,
    build_reflection_prune_op, build_reflection_supersede_op, push_canonical_edge_add,
};
use kernel_core::models::{EdgeKind, MemorySetField, ReflectionProposal};
use kernel_core::ops::OpPayload;
use kernel_store::RevisionCheck;

pub(super) fn apply_promote_or_merge_memory(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let existing = state.store.get_memory(key)?;
    let (mem_id, canonical_key, upsert_op, chk) =
        build_reflection_promote_or_merge_op(&state.store, key, existing.as_ref(), prop, now)
            .map_err(|e| anyhow!("{}", e))?;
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
        let (op, chk) = super::apply::build_conditional_learning_status_op(
            &state.store,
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
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(anyhow!(
            "target memory not found for supersede_memory: {}",
            key
        ));
    };
    let superseded_by = prop
        .payload
        .get("superseded_by")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("payload.superseded_by is required for supersede_memory"))?;
    let (upsert_op, chk) =
        build_reflection_supersede_op(&state.store, &mem, superseded_by, prop, now)
            .map_err(|e| anyhow!("{}", e))?;
    rev_checks.push(chk);
    ops.push(upsert_op);
    let g = state.store.graph();
    push_canonical_edge_add(
        &g,
        &state.store,
        superseded_by,
        EdgeKind::Supersedes,
        &mem.key,
        ops,
    );
    Ok(())
}

pub(super) fn apply_prune_memory(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    ops: &mut Vec<OpPayload>,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<()> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(anyhow!("target memory not found for prune_memory: {}", key));
    };
    let (upsert_op, chk) =
        build_reflection_prune_op(&state.store, &mem, prop, now).map_err(|e| anyhow!("{}", e))?;
    rev_checks.push(chk);
    ops.push(upsert_op);
    Ok(())
}

pub(super) fn apply_promote_scope(
    state: &AppState,
    key: &str,
    prop: &ReflectionProposal,
    now: &str,
    rev_checks: &mut Vec<RevisionCheck>,
) -> Result<(String, OpPayload)> {
    let Some(mem) = state.store.get_memory(key)? else {
        return Err(anyhow!(
            "target memory not found for promote_scope: {}",
            key
        ));
    };
    let (target_scope, upsert_op, chk) =
        build_reflection_promote_scope_op(&state.store, &mem, prop, now)
            .map_err(|e| anyhow!("{}", e))?;
    rev_checks.push(chk);
    Ok((target_scope, upsert_op))
}
