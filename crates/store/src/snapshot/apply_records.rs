use super::apply_records_ext::{
    apply_alias_pair_snap, apply_asset_snap, apply_daily_note_snap, apply_dream_run_snap,
    apply_entity_tombstone_snap, apply_eval_case_snap, apply_eval_run_snap, apply_learning_snap,
    apply_proposal_snap, apply_recall_trace_snap, apply_recipe_snap, apply_scope_redirect_snap,
    apply_timeline_event_snap, apply_transcript_chunk_snap, apply_transcript_remote_object_snap,
    apply_transcript_session_snap,
};
use super::mappers::map_memory_snap_row;
use super::restore::RestoreAcc;
use super::{
    sanitize_todo_attachments_json, ActivationCitationDaysBlockSnapRow, ActivationPulseSnapRow,
    ActivationTraceFeedbackSnapRow, ActivationTraceTargetSnapRow, MemoryActivationSnapRow,
    MemoryEdgeSnapRow, MemoryIdAliasSnapRow, MemorySetItemSnapRow, MemorySnapRow, SnapshotRecord,
    TodoSnapRow, WorkstreamIdAliasSnapRow, WorkstreamRefSnapRow, WorkstreamSnapRow,
};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};
use std::path::Path;

pub(super) fn normalize_raw_scope<'a>(raw_scope_id: &'a str, scope_id: &'a str) -> &'a str {
    if !raw_scope_id.is_empty() {
        raw_scope_id
    } else if !scope_id.is_empty() {
        scope_id
    } else {
        "personal"
    }
}

fn compute_workstream_snap_raw_rev(r: &WorkstreamSnapRow, raw_scope: &str) -> String {
    let prov: serde_json::Value = serde_json::from_str(&r.provenance_json).unwrap_or_default();
    crate::apply::compute_workstream_rev(&crate::apply::WorkstreamRevisionFields {
        scope_id: raw_scope,
        slug: &r.slug,
        title: &r.title,
        status: &r.status,
        goal: &r.goal,
        current_state: &r.current_state,
        cautions_json: &r.cautions_json,
        decisions_json: &r.decisions_json,
        blockers_json: &r.blockers_json,
        open_questions_json: &r.open_questions_json,
        next_steps_json: &r.next_steps_json,
        touched_files_json: &r.touched_files_json,
        repo_refs_json: &r.repo_refs_json,
        canvas_layout_json: &r.canvas_layout_json,
        provenance: &prov,
    })
}

fn merge_workstream_snap_existing(
    tx: &Transaction<'_>,
    r: &mut WorkstreamSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    let orig_id = r.id.clone();
    r.id = crate::apply::resolve_workstream_canonical_id(tx, &r.id)?;
    crate::apply::attach_tombstone_natural_key(tx, crate::apply::KIND_WORKSTREAM, &r.id, &r.slug)?;
    for t in crate::apply::load_tombstones_by_natural_key(
        tx,
        crate::apply::KIND_WORKSTREAM,
        &r.slug,
    )? {
        if t.entity_id != r.id {
            let out = crate::apply::converge_workstream_id(tx, &t.entity_id, &r.id)?;
            acc.ref_fts_keys.extend(out.moved_refs);
            if out.migrated_live_row {
                acc.ws_fts_ids.push(out.canonical_id.clone());
            }
            r.id = out.canonical_id;
        }
    }
    if crate::apply::load_tombstone(tx, crate::apply::KIND_WORKSTREAM, &r.id)?
        .is_some_and(|t| r.hlc_sort.as_str() <= t.hlc_sort.as_str())
    {
        return Ok(false);
    }
    let Some(cur) = crate::apply::load_workstream_lww_order(tx, &r.id, Some(&r.slug))? else {
        return Ok(true);
    };
    let out = crate::apply::converge_workstream_id(tx, &cur.id, &r.id)?;
    acc.ref_fts_keys.extend(out.moved_refs);
    if out.migrated_live_row {
        acc.ws_fts_ids.push(out.canonical_id.clone());
    }
    let canon_id = out.canonical_id;
    if orig_id != canon_id {
        acc.ws_id_remap.insert(orig_id, canon_id.clone());
    }
    let min_created = if r.created_at < cur.created_at {
        r.created_at.clone()
    } else {
        cur.created_at.clone()
    };
    let inc_raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id);
    let inc_raw_rev = compute_workstream_snap_raw_rev(r, inc_raw_scope);
    let inc_ref = crate::apply::WorkstreamLwwRef {
        hlc_sort: &r.hlc_sort,
        winner_op_id: &r.winner_op_id,
        raw_scope_id: inc_raw_scope,
        updated_at: &r.updated_at,
        raw_content_rev: &inc_raw_rev,
    };
    let cur_wins = crate::apply::workstream_lww_cmp(&cur.as_ref(), &inc_ref).is_ge();
    if cur_wins {
        if min_created != cur.created_at {
            tx.execute(
                "UPDATE workstreams SET created_at = ?2 WHERE id = ?1",
                params![&canon_id, &min_created],
            )?;
        }
        acc.ws_fts_ids.push(canon_id);
        return Ok(false);
    }
    r.id = canon_id;
    r.created_at = min_created;
    Ok(true)
}

fn reconcile_workstream_snap_scope_revision(
    tx: &Transaction<'_>,
    r: &mut WorkstreamSnapRow,
    raw_scope: &str,
) -> Result<()> {
    let canon_scope = crate::apply::resolve_scope_in_tx(tx, raw_scope)?;
    if canon_scope == r.scope_id {
        return Ok(());
    }
    r.scope_id = canon_scope;
    let prov_val: serde_json::Value =
        serde_json::from_str(&r.provenance_json).unwrap_or_else(|_| serde_json::json!({}));
    r.revision = crate::apply::compute_workstream_rev(&crate::apply::WorkstreamRevisionFields {
        scope_id: &r.scope_id,
        slug: &r.slug,
        title: &r.title,
        status: &r.status,
        goal: &r.goal,
        current_state: &r.current_state,
        cautions_json: &r.cautions_json,
        decisions_json: &r.decisions_json,
        blockers_json: &r.blockers_json,
        open_questions_json: &r.open_questions_json,
        next_steps_json: &r.next_steps_json,
        touched_files_json: &r.touched_files_json,
        repo_refs_json: &r.repo_refs_json,
        canvas_layout_json: &r.canvas_layout_json,
        provenance: &prov_val,
    });
    Ok(())
}

fn apply_workstream_snap(
    tx: &Transaction<'_>,
    mut r: WorkstreamSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if r.deleted != 0 {
        anyhow::bail!(
            "unsupported soft-deleted workstream snapshot row '{}': deletions must be encoded as entity_tombstones",
            r.id
        );
    }
    if merge_lww && !merge_workstream_snap_existing(tx, &mut r, acc)? {
        return Ok(false);
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    if merge_lww {
        reconcile_workstream_snap_scope_revision(tx, &mut r, &raw_scope)?;
    }
    tx.execute(
        "INSERT INTO workstreams(
            id, scope_id, raw_scope_id, slug, title, status, goal, current_state, cautions_json,
            decisions_json, blockers_json, open_questions_json, next_steps_json,
            touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
            revision, hlc_sort, winner_op_id, created_at, updated_at, deleted
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
         ON CONFLICT(id) DO UPDATE SET
            scope_id = excluded.scope_id, raw_scope_id = excluded.raw_scope_id,
            slug = excluded.slug, title = excluded.title,
            status = excluded.status, goal = excluded.goal, current_state = excluded.current_state,
            cautions_json = excluded.cautions_json, decisions_json = excluded.decisions_json,
            blockers_json = excluded.blockers_json, open_questions_json = excluded.open_questions_json,
            next_steps_json = excluded.next_steps_json, touched_files_json = excluded.touched_files_json,
            provenance_json = excluded.provenance_json, repo_refs_json = excluded.repo_refs_json,
            canvas_layout_json = excluded.canvas_layout_json, revision = excluded.revision,
            hlc_sort = excluded.hlc_sort, winner_op_id = excluded.winner_op_id,
            created_at = excluded.created_at, updated_at = excluded.updated_at,
            deleted = excluded.deleted",
        params![
            r.id, r.scope_id, raw_scope, r.slug, r.title, r.status, r.goal, r.current_state, r.cautions_json,
            r.decisions_json, r.blockers_json, r.open_questions_json, r.next_steps_json,
            r.touched_files_json, r.provenance_json, r.repo_refs_json, r.canvas_layout_json,
            r.revision, r.hlc_sort, r.winner_op_id, r.created_at, r.updated_at, r.deleted,
        ],
    )?;
    acc.ws_fts_ids.push(r.id);
    Ok(true)
}

fn merge_workstream_ref_snap_existing(
    tx: &Transaction<'_>,
    r: &mut WorkstreamRefSnapRow,
) -> Result<bool> {
    let q = tx.query_row(
        "SELECT id, description, kind, content_md, metadata_json, hlc_sort, winner_op_id, updated_at, created_at
         FROM workstream_refs WHERE id = ?1 OR (workstream_id = ?2 AND name = ?3) LIMIT 1",
        params![&r.id, &r.workstream_id, &r.name],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        },
    );
    let Some((cur_id, cur_desc, cur_kind, cur_body, cur_meta, cur_hlc, cur_op, cur_upd, cur_created)) =
        q.optional()?
    else {
        return Ok(true);
    };
    let min_created = if r.created_at < cur_created {
        r.created_at.clone()
    } else {
        cur_created.clone()
    };
    let cur_fields = crate::apply::WorkstreamRefLwwFields {
        id: &cur_id,
        description: &cur_desc,
        kind: &cur_kind,
        content_md: &cur_body,
        metadata_json: &cur_meta,
        hlc_sort: &cur_hlc,
        winner_op_id: &cur_op,
        updated_at: &cur_upd,
    };
    let inc_fields = crate::apply::WorkstreamRefLwwFields {
        id: &r.id,
        description: &r.description,
        kind: &r.kind,
        content_md: &r.content_md,
        metadata_json: &r.metadata_json,
        hlc_sort: &r.hlc_sort,
        winner_op_id: &r.winner_op_id,
        updated_at: &r.updated_at,
    };
    if crate::apply::workstream_ref_lww_cmp(&cur_fields, &inc_fields).is_ge() {
        if min_created != cur_created {
            tx.execute(
                "UPDATE workstream_refs SET created_at = ?2 WHERE id = ?1",
                params![cur_id, min_created],
            )?;
        }
        return Ok(false);
    }
    if r.id != cur_id {
        tx.execute("DELETE FROM workstream_refs_fts WHERE ref_id = ?1", [&cur_id])?;
        tx.execute("DELETE FROM workstream_refs WHERE id = ?1", [&cur_id])?;
    }
    r.created_at = min_created;
    Ok(true)
}

fn apply_workstream_ref_snap(
    tx: &Transaction<'_>,
    mut r: WorkstreamRefSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if merge_lww {
        if let Some(mapped) = acc.ws_id_remap.get(&r.workstream_id) {
            r.workstream_id = mapped.clone();
        }
        r.workstream_id = crate::apply::resolve_workstream_canonical_id(tx, &r.workstream_id)?;
        if crate::apply::load_tombstone(tx, crate::apply::KIND_WORKSTREAM, &r.workstream_id)?
            .is_some_and(|t| r.hlc_sort.as_str() <= t.hlc_sort.as_str())
        {
            return Ok(false);
        }
        if !merge_workstream_ref_snap_existing(tx, &mut r)? {
            return Ok(false);
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO workstream_refs(
            id, workstream_id, name, description, kind, content_md,
            metadata_json, hlc_sort, winner_op_id, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md,
            r.metadata_json, r.hlc_sort, r.winner_op_id, r.created_at, r.updated_at,
        ],
    )?;
    acc.ref_fts_keys.push((r.workstream_id, r.name));
    Ok(true)
}

fn merge_todo_snap_existing(
    tx: &Transaction<'_>,
    r: &mut TodoSnapRow,
    raw_scope: &str,
    clean_att: &str,
) -> Result<bool> {
    if crate::apply::load_tombstone(tx, crate::apply::KIND_TODO, &r.id)?
        .is_some_and(|t| r.hlc_sort.as_str() <= t.hlc_sort.as_str())
    {
        return Ok(false);
    }
    let orig_ws_id = r.workstream_id.clone();
    r.workstream_id = crate::apply::resolve_opt_workstream_id(tx, r.workstream_id.as_deref())?;
    let canon_scope = crate::apply::resolve_scope_in_tx(tx, raw_scope)?;
    if r.workstream_id != orig_ws_id || canon_scope != r.scope_id {
        r.scope_id = canon_scope;
        r.revision = crate::apply::compute_todo_revision(&crate::apply::TodoRevisionFields {
            scope_id: &r.scope_id,
            workstream_id: r.workstream_id.as_deref(),
            title: &r.title,
            description: &r.description,
            status: &r.status,
            priority: r.priority,
            due_at: r.due_at.as_deref(),
            source: &r.source,
            blocker_reason: &r.blocker_reason,
            tags_json: &r.tags_json,
            attachments_json: clean_att,
        });
    }
    if let Some((cur_hlc, cur_winner, cur_created)) = tx
        .query_row(
            "SELECT hlc_sort, winner_op_id, created_at FROM todos WHERE id = ?1 LIMIT 1",
            [&r.id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
        )
        .optional()?
    {
        let min_created = if r.created_at < cur_created {
            r.created_at.clone()
        } else {
            cur_created.clone()
        };
        if (cur_hlc.as_str(), cur_winner.as_str()) > (r.hlc_sort.as_str(), r.winner_op_id.as_str()) {
            if min_created != cur_created {
                tx.execute(
                    "UPDATE todos SET created_at = ?2 WHERE id = ?1",
                    params![&r.id, &min_created],
                )?;
            }
            return Ok(false);
        }
        r.created_at = min_created;
    }
    Ok(true)
}

fn apply_todo_snap(
    tx: &Transaction<'_>,
    mut r: TodoSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if r.deleted != 0 {
        anyhow::bail!(
            "unsupported soft-deleted todo snapshot row '{}': deletions must be encoded as entity_tombstones",
            r.id
        );
    }
    let clean_att = sanitize_todo_attachments_json(&r.attachments_json);
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    if merge_lww && !merge_todo_snap_existing(tx, &mut r, &raw_scope, &clean_att)? {
        return Ok(false);
    }
    tx.execute(
        "INSERT OR REPLACE INTO todos(
            id, scope_id, raw_scope_id, workstream_id, title, description, status, priority, due_at,
            source, blocker_reason, tags_json, attachments_json, revision, hlc_sort, winner_op_id,
            created_at, updated_at, deleted
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            r.id, r.scope_id, raw_scope, r.workstream_id, r.title, r.description, r.status,
            r.priority, r.due_at, r.source, r.blocker_reason, r.tags_json, clean_att,
            r.revision, r.hlc_sort, r.winner_op_id, r.created_at, r.updated_at, r.deleted,
        ],
    )?;
    Ok(true)
}

fn apply_memory_snap(
    tx: &Transaction<'_>,
    mut r: MemorySnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if merge_lww {
        r.id = crate::apply::resolve_memory_canonical_id(tx, &r.id)?;
        let existing = tx
            .query_row(
                "SELECT id, scope_id, raw_scope_id, key, name, title, layer, status, is_init,
                        freshness_profile, description, body, pattern_key, component, kind, stage,
                        actionability, recurrence_count, last_updated_at, last_confirmed_at,
                        verification_status, provenance_json, body_base_op_id,
                        conflict_branches_json, winner_dot, meta_hlc_sort, meta_op_id, revision,
                        hlc_sort, deleted
                 FROM memories WHERE id = ?1 OR key = ?2 LIMIT 1",
                params![&r.id, &r.key],
                map_memory_snap_row,
            )
            .optional()?;
        if let Some(cur) = existing {
            let canon_id = crate::apply::converge_memory_id(tx, &cur.id, &r.id)?;
            acc.mem_mv_reproject_ids.push(canon_id.clone());
            // Pure MetadataRegister LWW ordered strictly by `(meta_hlc_sort, meta_op_id)`.
            // Surviving content heads `H` and retired dots `T` are merged independently via
            // `MemoryContentVersion` / `MemoryRetiredDotsBlock` and reprojected post-alias!
            if (cur.meta_hlc_sort.as_str(), cur.meta_op_id.as_str())
                >= (r.meta_hlc_sort.as_str(), r.meta_op_id.as_str())
            {
                return Ok(false);
            }
            r.id = canon_id;
        }
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    if merge_lww {
        r.scope_id = crate::apply::resolve_scope_in_tx(tx, &raw_scope)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO memories(
            id, scope_id, raw_scope_id, key, name, title, layer, status, is_init, freshness_profile,
            description, body, pattern_key, component, kind, stage, actionability,
            recurrence_count, last_updated_at, last_confirmed_at, verification_status,
            provenance_json, body_base_op_id, conflict_branches_json, winner_dot,
            meta_hlc_sort, meta_op_id, revision, hlc_sort, deleted
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22, ?23, '[]', ?24, ?25, ?26, ?27, ?28, ?29
         )",
        params![
            r.id, r.scope_id, raw_scope, r.key, r.name, r.title, r.layer, r.status, r.is_init,
            r.freshness_profile, r.description, r.body, r.pattern_key, r.component,
            r.kind, r.stage, r.actionability, r.recurrence_count, r.last_updated_at,
            r.last_confirmed_at, r.verification_status, r.provenance_json,
            r.body_base_op_id, r.winner_dot, r.meta_hlc_sort, r.meta_op_id, r.revision,
            r.hlc_sort, r.deleted,
        ],
    )?;
    acc.mem_mv_reproject_ids.push(r.id.clone());
    if r.deleted == 0 || merge_lww {
        acc.mem_fts_ids.push(r.id);
    }
    Ok(true)
}

fn apply_memory_edge_snap(
    tx: &Transaction<'_>,
    mut r: MemoryEdgeSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if merge_lww {
        r.src_id = crate::apply::resolve_memory_canonical_id(tx, &r.src_id)?;
        r.dst_id = crate::apply::resolve_memory_canonical_id(tx, &r.dst_id)?;
        let cur: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT last_hlc, winner_op_id, deleted FROM memory_edges
                 WHERE src_id = ?1 AND kind = ?2 AND dst_id = ?3",
                params![&r.src_id, &r.kind, &r.dst_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((cur_hlc, cur_op, cur_del)) = cur {
            if (cur_hlc.as_str(), cur_op.as_str(), cur_del)
                >= (r.last_hlc.as_str(), r.winner_op_id.as_str(), r.deleted)
            {
                return Ok(false);
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_edges(src_id, kind, dst_id, last_hlc, winner_op_id, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![r.src_id, r.kind, r.dst_id, r.last_hlc, r.winner_op_id, r.deleted],
    )?;
    Ok(true)
}

fn apply_memory_set_snap(
    tx: &Transaction<'_>,
    mut r: MemorySetItemSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if merge_lww {
        r.memory_id = crate::apply::resolve_memory_canonical_id(tx, &r.memory_id)?;
        let cur: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT last_hlc, winner_op_id, deleted FROM memory_set_items
                 WHERE memory_id = ?1 AND field = ?2 AND value = ?3",
                params![&r.memory_id, &r.field, &r.value],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((cur_hlc, cur_op, cur_del)) = cur {
            if (cur_hlc.as_str(), cur_op.as_str(), cur_del)
                >= (r.last_hlc.as_str(), r.winner_op_id.as_str(), r.deleted)
            {
                return Ok(false);
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_set_items(memory_id, field, value, last_hlc, winner_op_id, deleted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![r.memory_id, r.field, r.value, r.last_hlc, r.winner_op_id, r.deleted],
    )?;
    Ok(true)
}

fn apply_activation_citation_days_block_snap(
    tx: &Transaction<'_>,
    r: ActivationCitationDaysBlockSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if r.days_utc.is_empty() {
        return Ok(false);
    }
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO activation_citation_days(raw_target, day_utc) VALUES (?1, ?2)",
    )?;
    let mut any = false;
    for day in r.days_utc {
        if let Some(parsed) = crate::activation::parse_utc_day(&day) {
            let norm = parsed.format("%Y-%m-%d").to_string();
            stmt.execute(params![&r.raw_target, &norm])?;
            any = true;
        }
    }
    if any {
        acc.saw_activation_facts = true;
    }
    Ok(any)
}

fn apply_activation_pulse_snap(
    tx: &Transaction<'_>,
    r: ActivationPulseSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    tx.execute(
        "INSERT OR IGNORE INTO activation_pulses(pulse_id, raw_target, ts_ms, fast_milli, slow_milli)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![r.pulse_id, r.raw_target, r.ts_ms, r.fast_milli, r.slow_milli],
    )?;
    acc.saw_activation_facts = true;
    Ok(true)
}

fn apply_activation_trace_target_snap(
    tx: &Transaction<'_>,
    r: ActivationTraceTargetSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    tx.execute(
        "INSERT OR IGNORE INTO activation_trace_targets(trace_id, raw_target) VALUES (?1, ?2)",
        params![r.trace_id, r.raw_target],
    )?;
    acc.saw_activation_facts = true;
    Ok(true)
}

fn apply_activation_trace_feedback_snap(
    tx: &Transaction<'_>,
    r: ActivationTraceFeedbackSnapRow,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    tx.execute(
        "INSERT OR IGNORE INTO activation_trace_feedbacks(op_id, trace_id, outcome, ts_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![r.op_id, r.trace_id, r.outcome, r.ts_ms],
    )?;
    acc.saw_activation_facts = true;
    Ok(true)
}

fn apply_activation_snap(
    tx: &Transaction<'_>,
    mut r: MemoryActivationSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if merge_lww {
        let existing = tx
            .query_row(
                "SELECT citation_days, last_cited_day, cited_days_mask,
                        fast_energy, slow_energy, ref_ts, last_touched_at
                 FROM memory_activation_stats WHERE memory_key = ?1",
                [&r.memory_key],
                |row| {
                    Ok(crate::activation::ActivationRow {
                        citation_days: row.get::<_, i64>(0)?.max(0) as u32,
                        last_cited_day: row.get(1)?,
                        cited_days_mask: row.get::<_, i64>(2)? as u64,
                        fast_energy: row.get(3)?,
                        slow_energy: row.get(4)?,
                        ref_ts: row.get(5)?,
                        last_touched_at: row.get(6)?,
                    })
                },
            )
            .optional()?;
        if let Some(cur) = existing {
            let merged = crate::activation::merge_activation_rows(
                cur,
                crate::activation::ActivationRow {
                    citation_days: r.citation_days.max(0) as u32,
                    last_cited_day: r.last_cited_day,
                    cited_days_mask: r.cited_days_mask as u64,
                    fast_energy: r.fast_energy,
                    slow_energy: r.slow_energy,
                    ref_ts: r.ref_ts,
                    last_touched_at: r.last_touched_at,
                },
            );
            r.citation_days = merged.citation_days as i64;
            r.last_cited_day = merged.last_cited_day;
            r.cited_days_mask = merged.cited_days_mask as i64;
            r.fast_energy = merged.fast_energy;
            r.slow_energy = merged.slow_energy;
            r.ref_ts = merged.ref_ts;
            r.last_touched_at = merged.last_touched_at;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_activation_stats(
            memory_key, citation_days, last_cited_day, cited_days_mask,
            fast_energy, slow_energy, ref_ts, last_touched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            r.memory_key, r.citation_days, r.last_cited_day, r.cited_days_mask,
            r.fast_energy, r.slow_energy, r.ref_ts, r.last_touched_at,
        ],
    )?;
    Ok(true)
}

fn apply_ws_alias_snap(
    tx: &Transaction<'_>,
    r: WorkstreamIdAliasSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if merge_lww {
        acc.ws_alias_pairs.push((r.alias_id, r.canonical_id));
        return Ok(true);
    }
    let canon = crate::apply::resolve_workstream_canonical_id(tx, &r.canonical_id)?;
    tx.execute(
        "INSERT OR IGNORE INTO workstream_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![&r.alias_id, &canon],
    )?;
    tx.execute(
        "UPDATE workstream_id_aliases SET canonical_id = ?2 WHERE canonical_id = ?1",
        params![&r.alias_id, &canon],
    )?;
    Ok(true)
}

fn apply_mem_alias_snap(
    tx: &Transaction<'_>,
    r: MemoryIdAliasSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if merge_lww {
        acc.mem_alias_pairs.push((r.alias_id, r.canonical_id));
        return Ok(true);
    }
    tx.execute(
        "INSERT OR IGNORE INTO memory_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
        params![r.alias_id, r.canonical_id],
    )?;
    Ok(true)
}

pub(super) fn apply_snapshot_record(
    tx: &Transaction<'_>,
    rec: SnapshotRecord,
    data_store_dir: Option<&Path>,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    match rec {
        SnapshotRecord::Workstream(r) => apply_workstream_snap(tx, r, merge_lww, acc),
        SnapshotRecord::WorkstreamIdAlias(r) => apply_ws_alias_snap(tx, r, merge_lww, acc),
        SnapshotRecord::WorkstreamRef(r) => apply_workstream_ref_snap(tx, r, merge_lww, acc),
        SnapshotRecord::Todo(r) => apply_todo_snap(tx, r, merge_lww),
        SnapshotRecord::Memory(r) => apply_memory_snap(tx, r, merge_lww, acc),
        SnapshotRecord::MemoryContentVersion(r) => {
            super::conflict_branches::stage_memory_content_version_in_tx(tx, r, acc)
        }
        SnapshotRecord::MemoryRetiredDotsBlock(r) => {
            super::conflict_branches::stage_memory_retired_dots_in_tx(tx, r, acc)
        }
        SnapshotRecord::MemoryIdAlias(r) => apply_mem_alias_snap(tx, r, merge_lww, acc),
        SnapshotRecord::MemoryEdge(r) => apply_memory_edge_snap(tx, r, merge_lww),
        SnapshotRecord::MemorySetItem(r) => apply_memory_set_snap(tx, r, merge_lww),
        SnapshotRecord::MemoryActivation(r) => apply_activation_snap(tx, r, merge_lww),
        SnapshotRecord::ActivationCitationDaysBlock(r) => {
            apply_activation_citation_days_block_snap(tx, r, acc)
        }
        SnapshotRecord::ActivationPulse(r) => apply_activation_pulse_snap(tx, r, acc),
        SnapshotRecord::ActivationTraceTarget(r) => apply_activation_trace_target_snap(tx, r, acc),
        SnapshotRecord::ActivationTraceFeedback(r) => {
            apply_activation_trace_feedback_snap(tx, r, acc)
        }
        SnapshotRecord::Learning(r) => apply_learning_snap(tx, r, merge_lww, acc),
        SnapshotRecord::LearningIdAlias(r) => apply_alias_pair_snap(
            tx, "learning_id_aliases", r.alias_id, r.canonical_id, merge_lww, &mut acc.learning_alias_pairs,
        ),
        SnapshotRecord::TimelineEvent(r) => apply_timeline_event_snap(tx, r, merge_lww),
        SnapshotRecord::Asset(r) => apply_asset_snap(tx, r, merge_lww),
        SnapshotRecord::AssetIdAlias(r) => apply_alias_pair_snap(
            tx, "asset_id_aliases", r.alias_id, r.canonical_id, merge_lww, &mut acc.asset_alias_pairs,
        ),
        SnapshotRecord::ScopeRedirect(r) => {
            acc.saw_scope_redirect = true;
            apply_scope_redirect_snap(tx, r)
        }
        SnapshotRecord::EntityTombstone(r) => {
            acc.saw_tombstone = true;
            if merge_lww && !r.natural_key.is_empty() {
                acc.observed_tombstone_nks.push((
                    r.entity_kind.clone(),
                    r.entity_id.clone(),
                    r.natural_key.clone(),
                ));
            }
            apply_entity_tombstone_snap(tx, r)
        }
        SnapshotRecord::Recipe(r) => apply_recipe_snap(tx, r, merge_lww),
        SnapshotRecord::EvalCase(r) => apply_eval_case_snap(tx, r, merge_lww),
        SnapshotRecord::EvalRun(r) => apply_eval_run_snap(tx, r),
        SnapshotRecord::RecallTrace(r) => apply_recall_trace_snap(tx, r, merge_lww),
        SnapshotRecord::ReflectionProposal(r) => apply_proposal_snap(tx, r, merge_lww),
        SnapshotRecord::TranscriptSession(r) => {
            apply_transcript_session_snap(tx, r, merge_lww, acc)
        }
        SnapshotRecord::TranscriptChunk(r) => {
            apply_transcript_chunk_snap(tx, r, data_store_dir, acc)
        }
        SnapshotRecord::TranscriptRemoteObject(r) => apply_transcript_remote_object_snap(tx, r),
        SnapshotRecord::DreamRun(r) => apply_dream_run_snap(tx, r, merge_lww),
        SnapshotRecord::DailyNote(r) => apply_daily_note_snap(tx, r, merge_lww),
    }
}
