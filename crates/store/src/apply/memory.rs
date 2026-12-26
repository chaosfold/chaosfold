use super::memory_mv::{
    insert_head_if_unretired_in_tx, migrate_memory_mv_tables_in_tx,
    project_memory_from_mv_state_in_tx, resolve_upsert_causality, retire_dots_in_tx,
    MemoryHeadVersion,
};
use super::{map_string_col0, resolve_scope_in_tx, DirtyFts};
use crate::activation::{
    hlc_ms_to_rfc3339, record_activation_pulse_for_op, reproject_activation_for_memory_in_tx,
    upsert_activation_pulses,
};
use anyhow::Result;
use kernel_core::ops::{MemoryContentIntent, OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};

pub(crate) fn recompute_memory_revisions_for_filter(
    tx: &Transaction<'_>,
    where_sql: &str,
    param: &str,
) -> rusqlite::Result<usize> {
    let sql = format!("SELECT id FROM memories WHERE {}", where_sql);
    let ids: Vec<String> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map([param], map_string_col0)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut updated = 0usize;
    for id in ids {
        if project_memory_from_mv_state_in_tx(tx, &id)? {
            updated += 1;
        }
    }
    Ok(updated)
}

pub(crate) fn resolve_memory_canonical_id(
    tx: &Transaction<'_>,
    raw_id: &str,
) -> rusqlite::Result<String> {
    Ok(tx
        .query_row(
            "SELECT canonical_id FROM memory_id_aliases WHERE alias_id = ?1",
            [raw_id],
            map_string_col0,
        )
        .optional()?
        .unwrap_or_else(|| raw_id.to_string()))
}

/// Converge two distinct memory IDs colliding on the same natural `key` onto the deterministic
/// lexicographically smallest canonical ID, recording the alias and migrating MV-Register content
/// versions, retired dots, set items, and edges.
pub(crate) fn converge_memory_id(
    tx: &Transaction<'_>,
    existing_id: &str,
    incoming_id: &str,
) -> rusqlite::Result<String> {
    if existing_id == incoming_id {
        return Ok(existing_id.to_string());
    }
    let (canonical, losing, migrated_existing) = if incoming_id < existing_id {
        (incoming_id.to_string(), existing_id.to_string(), true)
    } else {
        (existing_id.to_string(), incoming_id.to_string(), false)
    };
    if migrated_existing {
        tx.execute(
            "UPDATE memories SET id = ?2 WHERE id = ?1",
            params![&losing, &canonical],
        )?;
        tx.execute("DELETE FROM memories_fts WHERE memory_id = ?1", [&losing])?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "UPDATE memory_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![&losing, &canonical],
    )?;
    migrate_memory_mv_tables_in_tx(tx, &losing, &canonical)?;
    tx.execute(
        "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, winner_op_id, deleted)
         SELECT ?2, field, value, last_hlc, winner_op_id, deleted
         FROM memory_set_items WHERE memory_id = ?1
         ON CONFLICT(memory_id, field, value) DO UPDATE SET
            last_hlc = excluded.last_hlc,
            winner_op_id = excluded.winner_op_id,
            deleted = excluded.deleted
         WHERE (memory_set_items.last_hlc, memory_set_items.winner_op_id, memory_set_items.deleted)
            < (excluded.last_hlc, excluded.winner_op_id, excluded.deleted)",
        params![&losing, &canonical],
    )?;
    tx.execute("DELETE FROM memory_set_items WHERE memory_id = ?1", [&losing])?;
    tx.execute(
        "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, winner_op_id, deleted)
         SELECT CASE WHEN src_id = ?1 THEN ?2 ELSE src_id END, kind,
                CASE WHEN dst_id = ?1 THEN ?2 ELSE dst_id END, last_hlc, winner_op_id, deleted
         FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1
         ON CONFLICT(src_id, kind, dst_id) DO UPDATE SET
            last_hlc = excluded.last_hlc,
            winner_op_id = excluded.winner_op_id,
            deleted = excluded.deleted
         WHERE (memory_edges.last_hlc, memory_edges.winner_op_id, memory_edges.deleted)
            < (excluded.last_hlc, excluded.winner_op_id, excluded.deleted)",
        params![&losing, &canonical],
    )?;
    tx.execute(
        "DELETE FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
        [&losing],
    )?;
    if let Some(canon_key) = tx
        .query_row("SELECT key FROM memories WHERE id = ?1", [&canonical], map_string_col0)
        .optional()?
    {
        reproject_activation_for_memory_in_tx(tx, &canonical, &canon_key, &[&losing])?;
    }
    Ok(canonical)
}

fn upsert_memory_metadata_register(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    canonical_id: &str,
    hlc_sort: &str,
    existing_meta: Option<(String, String)>,
) -> Result<()> {
    let OpPayload::MemoryUpsert {
        key, name, title, layer, status, is_init, freshness_profile, description, body,
        pattern_key, component, kind, stage, actionability, recurrence_count,
        last_updated_at, last_confirmed_at, verification_status, provenance, ..
    } = &env.payload
    else {
        unreachable!()
    };
    let canon_scope = resolve_scope_in_tx(tx, &env.scope_id)?;
    let prov_json = serde_json::to_string(provenance)?;
    let Some((cur_meta_hlc, cur_meta_op)) = existing_meta else {
        tx.execute(
            "INSERT INTO memories(
                id, scope_id, raw_scope_id, key, name, title, layer, status, is_init,
                freshness_profile, description, body, pattern_key, component, kind, stage,
                actionability, recurrence_count, last_updated_at, last_confirmed_at,
                verification_status, provenance_json, body_base_op_id, conflict_branches_json,
                winner_dot, meta_hlc_sort, meta_op_id, revision, hlc_sort, deleted
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21, ?22, '', '[]',
                '', ?23, ?24, '', ?23, 0
             )",
            params![
                canonical_id, canon_scope, env.scope_id, key, name, title, layer, status,
                i64::from(*is_init), freshness_profile, description, body, pattern_key,
                component, kind, stage, actionability, recurrence_count, last_updated_at,
                last_confirmed_at, verification_status, prov_json, hlc_sort, env.op_id,
            ],
        )?;
        return Ok(());
    };
    if (hlc_sort, env.op_id.as_str()) > (cur_meta_hlc.as_str(), cur_meta_op.as_str()) {
        tx.execute(
            "UPDATE memories SET
                scope_id = ?2, raw_scope_id = ?3, name = ?4, title = ?5, layer = ?6,
                status = ?7, is_init = ?8, freshness_profile = ?9, pattern_key = ?10,
                component = ?11, kind = ?12, stage = ?13, actionability = ?14,
                recurrence_count = ?15, last_confirmed_at = ?16, verification_status = ?17,
                provenance_json = ?18, meta_hlc_sort = ?19, meta_op_id = ?20
             WHERE id = ?1",
            params![
                canonical_id, canon_scope, env.scope_id, name, title, layer, status,
                i64::from(*is_init), freshness_profile, pattern_key, component, kind,
                stage, actionability, recurrence_count, last_confirmed_at,
                verification_status, prov_json, hlc_sort, env.op_id,
            ],
        )?;
    }
    Ok(())
}

fn apply_memory_upsert(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    let OpPayload::MemoryUpsert {
        id, key, title, status, description, body, base_op_id, causality,
        last_updated_at, provenance, ..
    } = &env.payload
    else {
        unreachable!()
    };
    let incoming_id = resolve_memory_canonical_id(tx, id)?;
    let existing: Option<(String, String, String)> = tx
        .query_row(
            "SELECT id, meta_hlc_sort, meta_op_id FROM memories WHERE id = ?1 OR key = ?2 LIMIT 1",
            params![&incoming_id, key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (canonical_id, existing_meta) = match existing {
        None => {
            dirty.fresh_memories.insert(incoming_id.clone());
            (incoming_id, None)
        }
        Some((cur_id, mh, mo)) => {
            let canon = converge_memory_id(tx, &cur_id, &incoming_id)?;
            (canon, Some((mh, mo)))
        }
    };
    upsert_memory_metadata_register(tx, env, &canonical_id, hlc_sort, existing_meta)?;
    let (intent, observed_heads) = resolve_upsert_causality(
        &env.op_id,
        base_op_id,
        causality.as_ref(),
    )?;
    if intent != MemoryContentIntent::MetadataOnly {
        retire_dots_in_tx(tx, &canonical_id, &observed_heads)?;
        insert_head_if_unretired_in_tx(
            tx,
            &canonical_id,
            &MemoryHeadVersion {
                dot_op_id: env.op_id.clone(),
                replica_id: env.replica_id.clone(),
                hlc_sort: hlc_sort.to_string(),
                updated_at: last_updated_at.clone(),
                title: title.clone(),
                description: description.clone(),
                body: body.clone(),
            },
        )?;
    }
    project_memory_from_mv_state_in_tx(tx, &canonical_id)?;
    if status == "active" {
        let (df, ds) = upsert_activation_pulses(&env.actor.kind, &env.actor.client, provenance);
        if let Some(k) = record_activation_pulse_for_op(
            tx,
            &env.op_id,
            "u",
            key,
            last_updated_at,
            None,
            df,
            ds,
        )? {
            dirty.purge_plan.touched_activation_keys.insert(k);
        }
    }
    // Always reproject across `{key, canonical_id, aliases}` so pre-arrival pulses targeting
    // raw `id` converge identically to `M(id, key) -> P(id)`.
    if let Some(k) = reproject_activation_for_memory_in_tx(tx, &canonical_id, key, &[id.as_str()])? {
        dirty.purge_plan.touched_activation_keys.insert(k);
    }
    dirty.memories.insert(canonical_id);
    Ok(())
}

pub(super) fn apply_memory_op(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    hlc_sort: &str,
    dirty: &mut DirtyFts,
) -> Result<()> {
    match &env.payload {
        OpPayload::MemoryUpsert { .. } => apply_memory_upsert(tx, env, hlc_sort, dirty),
        OpPayload::MemorySetAdd { memory_id, field, value }
        | OpPayload::MemorySetRemove { memory_id, field, value } => {
            let deleted = i64::from(matches!(env.payload, OpPayload::MemorySetRemove { .. }));
            let canon_id = resolve_memory_canonical_id(tx, memory_id)?;
            tx.execute(
                "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, winner_op_id, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(memory_id, field, value) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    winner_op_id = excluded.winner_op_id,
                    deleted = excluded.deleted
                 WHERE (memory_set_items.last_hlc, memory_set_items.winner_op_id, memory_set_items.deleted)
                    < (excluded.last_hlc, excluded.winner_op_id, excluded.deleted)",
                params![canon_id, field.as_str(), value, hlc_sort, &env.op_id, deleted],
            )?;
            dirty.memories.insert(canon_id);
            Ok(())
        }
        OpPayload::EdgeAdd { src_id, kind, dst_id }
        | OpPayload::EdgeRemove { src_id, kind, dst_id } => {
            let is_add = matches!(env.payload, OpPayload::EdgeAdd { .. });
            let canon_src = resolve_memory_canonical_id(tx, src_id)?;
            let canon_dst = resolve_memory_canonical_id(tx, dst_id)?;
            tx.execute(
                "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, winner_op_id, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(src_id, kind, dst_id) DO UPDATE SET
                    last_hlc = excluded.last_hlc,
                    winner_op_id = excluded.winner_op_id,
                    deleted = excluded.deleted
                 WHERE (memory_edges.last_hlc, memory_edges.winner_op_id, memory_edges.deleted)
                    < (excluded.last_hlc, excluded.winner_op_id, excluded.deleted)",
                params![canon_src, kind.as_str(), canon_dst, hlc_sort, &env.op_id, i64::from(!is_add)],
            )?;
            if is_add {
                let edge_ts = hlc_ms_to_rfc3339(env.hlc.physical_ms);
                // Persist raw `dst_id` from OpPayload so `activation_pulses` never depends on
                // whether alias convergence ran before or after this `EdgeAdd`.
                if let Some(k) = record_activation_pulse_for_op(
                    tx,
                    &env.op_id,
                    "e",
                    dst_id,
                    &edge_ts,
                    None,
                    0.40,
                    0.35,
                )? {
                    dirty.purge_plan.touched_activation_keys.insert(k);
                }
            }
            Ok(())
        }
        _ => unreachable!(),
    }
}
