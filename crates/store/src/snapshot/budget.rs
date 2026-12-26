//! Exact post-serialization snapshot record byte-budget verification (`R14-P1-08`).
//!
//! Ensures no local transaction commits a row whose canonical JSONL `SnapshotRecord` line
//! (including JSON escaping and trailing `\n`) exceeds `MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES`.
//! Uses a fast SQLite `LENGTH(...)` lower-bound gate (`(raw + 4096) * 6 >= limit`) so normal
//! small writes incur negligible overhead while any near-limit or cumulatively grown row is
//! measured against the exact `SnapshotRecord` serializer before WAL append.

use super::mappers::*;
use super::write::{
    exact_snapshot_record_jsonl_bytes, ACTIVATION_DAYS_SNAPSHOT_BLOCK_SIZE,
    RETIRED_DOTS_SNAPSHOT_BLOCK_SIZE,
};
use super::{ActivationCitationDaysBlockSnapRow, MemoryRetiredDotsBlockSnapRow, SnapshotRecord};
use anyhow::{anyhow, Result};
use kernel_core::limits::PersistenceBudget;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{OptionalExtension, Transaction};

const JSON_ESCAPE_MAX_EXPANSION: usize = 6;
const JSON_RECORD_OVERHEAD_MARGIN: usize = 4096;

#[derive(Clone, Copy)]
struct SnapshotRecordBudget {
    max_raw: usize,
    max_compressed: usize,
}

impl SnapshotRecordBudget {
    fn from_persistence(b: PersistenceBudget) -> Self {
        Self {
            max_raw: b.max_snapshot_raw_bytes,
            max_compressed: b.max_snapshot_compressed_bytes,
        }
    }

    #[cfg(test)]
    fn uniform(limit: usize) -> Self {
        Self {
            max_raw: limit,
            max_compressed: limit,
        }
    }
}

fn might_exceed_snapshot_budget(raw_bytes: usize, max_chunk_bytes: SnapshotRecordBudget) -> bool {
    let effective = max_chunk_bytes.max_raw.min(max_chunk_bytes.max_compressed);
    raw_bytes
        .saturating_add(JSON_RECORD_OVERHEAD_MARGIN)
        .saturating_mul(JSON_ESCAPE_MAX_EXPANSION)
        >= effective
}

fn check_record_budget(
    table: &str,
    key: &str,
    rec: &SnapshotRecord,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let exact_bytes = exact_snapshot_record_jsonl_bytes(rec)?;
    if exact_bytes > max_chunk_bytes.max_raw {
        return Err(anyhow!(
            "committed {} row '{}' serialized snapshot record ({} bytes) exceeds hard snapshot chunk limit of {} bytes",
            table,
            key,
            exact_bytes,
            max_chunk_bytes.max_raw
        ));
    }
    let compress_threshold = max_chunk_bytes.max_compressed.saturating_sub(4096);
    if exact_bytes >= compress_threshold {
        let mut line = serde_json::to_string(rec)?;
        line.push('\n');
        let compressed = kernel_core::limits::zstd_encode_bounded(
            line.as_bytes(),
            max_chunk_bytes.max_raw,
            3,
            "snapshot chunk",
        )?;
        if compressed.len() > max_chunk_bytes.max_compressed {
            return Err(anyhow!(
                "committed {} row '{}' serialized snapshot record ({} compressed bytes) exceeds configured snapshot chunk limit of {} bytes",
                table,
                key,
                compressed.len(),
                max_chunk_bytes.max_compressed
            ));
        }
    }
    Ok(())
}

fn query_len_and_check(
    tx: &Transaction<'_>,
    table: &str,
    key: &str,
    len_sql: &str,
    row_sql: &str,
    mapper: fn(&rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRecord>,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let Some(raw_len) = tx
        .query_row(len_sql, [key], |r| r.get::<_, i64>(0))
        .optional()?
    else {
        return Ok(());
    };
    if !might_exceed_snapshot_budget(raw_len.max(0) as usize, max_chunk_bytes) {
        return Ok(());
    }
    if let Some(rec) = tx.query_row(row_sql, [key], mapper).optional()? {
        check_record_budget(table, key, &rec, max_chunk_bytes)?;
    }
    Ok(())
}

fn check_workstream_budget(
    tx: &Transaction<'_>,
    id: &str,
    slug: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let canonical = crate::apply::resolve_workstream_canonical_id(tx, id)?;
    let target = tx
        .query_row(
            "SELECT id FROM workstreams WHERE id = ?1 OR slug = ?2 LIMIT 1",
            [&canonical, slug],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(ws_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "workstreams",
        &ws_id,
        "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                LENGTH(CAST(slug AS BLOB))+LENGTH(CAST(title AS BLOB))+\
                LENGTH(CAST(goal AS BLOB))+LENGTH(CAST(current_state AS BLOB))+\
                LENGTH(CAST(decisions_json AS BLOB))+LENGTH(CAST(blockers_json AS BLOB))+\
                LENGTH(CAST(open_questions_json AS BLOB))+LENGTH(CAST(next_steps_json AS BLOB))+\
                LENGTH(CAST(touched_files_json AS BLOB))+LENGTH(CAST(provenance_json AS BLOB))+\
                LENGTH(CAST(repo_refs_json AS BLOB))+LENGTH(CAST(canvas_layout_json AS BLOB))+\
                LENGTH(CAST(cautions_json AS BLOB)) FROM workstreams WHERE id = ?1",
        "SELECT id, scope_id, raw_scope_id, slug, title, status, goal, current_state,
                decisions_json, blockers_json, open_questions_json, next_steps_json,
                touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                revision, hlc_sort, created_at, updated_at, deleted, cautions_json, winner_op_id
         FROM workstreams WHERE id = ?1",
        |r| Ok(SnapshotRecord::Workstream(map_workstream_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_workstream_ref_budget(
    tx: &Transaction<'_>,
    workstream_id: &str,
    name: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let ws_id = crate::apply::resolve_workstream_canonical_id(tx, workstream_id)?;
    let Some(raw_len) = tx
        .query_row(
            "SELECT LENGTH(CAST(name AS BLOB))+LENGTH(CAST(description AS BLOB))+\
                    LENGTH(CAST(content_md AS BLOB))+LENGTH(CAST(metadata_json AS BLOB))
             FROM workstream_refs WHERE workstream_id = ?1 AND name = ?2",
            [&ws_id, name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if !might_exceed_snapshot_budget(raw_len.max(0) as usize, max_chunk_bytes) {
        return Ok(());
    }
    if let Some(row) = tx
        .query_row(
            "SELECT id, workstream_id, name, description, kind, content_md,
                    metadata_json, hlc_sort, created_at, updated_at, winner_op_id
             FROM workstream_refs WHERE workstream_id = ?1 AND name = ?2",
            [&ws_id, name],
            map_workstream_ref_snap_row,
        )
        .optional()?
    {
        let label = format!("{}:{}", ws_id, name);
        check_record_budget("workstream_refs", &label, &SnapshotRecord::WorkstreamRef(row), max_chunk_bytes)?;
    }
    Ok(())
}

fn check_memory_budget(
    tx: &Transaction<'_>,
    id: &str,
    key: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let canonical = crate::apply::resolve_memory_canonical_id(tx, id)?;
    let target = tx
        .query_row(
            "SELECT id FROM memories WHERE id = ?1 OR key = ?2 LIMIT 1",
            [&canonical, key],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(mem_id) = target else {
        return Ok(());
    };
    let Some(raw_len) = tx
        .query_row(
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(key AS BLOB))+LENGTH(CAST(name AS BLOB))+LENGTH(CAST(title AS BLOB))+\
                    LENGTH(CAST(description AS BLOB))+LENGTH(CAST(body AS BLOB))+\
                    LENGTH(CAST(pattern_key AS BLOB))+LENGTH(CAST(component AS BLOB))+\
                    LENGTH(CAST(provenance_json AS BLOB))+LENGTH(CAST(body_base_op_id AS BLOB))
             FROM memories WHERE id = ?1",
            [&mem_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if might_exceed_snapshot_budget(raw_len.max(0) as usize, max_chunk_bytes) {
        if let Some(mut row) = tx
            .query_row(
                "SELECT id, scope_id, raw_scope_id, key, name, title, layer, status, is_init,
                        freshness_profile, description, body, pattern_key, component, kind, stage,
                        actionability, recurrence_count, last_updated_at, last_confirmed_at,
                        verification_status, provenance_json, body_base_op_id,
                        conflict_branches_json, winner_dot, meta_hlc_sort, meta_op_id, revision,
                        hlc_sort, deleted FROM memories WHERE id = ?1",
                [&mem_id],
                map_memory_snap_row,
            )
            .optional()?
        {
            row.conflict_branches_json = "[]".to_string();
            check_record_budget("memories", &mem_id, &SnapshotRecord::Memory(row), max_chunk_bytes)?;
        }
    }
    check_memory_mv_records_budget(tx, &mem_id, max_chunk_bytes)
}

fn check_memory_mv_records_budget(
    tx: &Transaction<'_>,
    mem_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let max_head_len: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(
                LENGTH(CAST(dot_op_id AS BLOB))+LENGTH(CAST(title AS BLOB))+\
                LENGTH(CAST(description AS BLOB))+LENGTH(CAST(body AS BLOB))
             ), 0) FROM memory_content_versions WHERE memory_id = ?1",
            [mem_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if might_exceed_snapshot_budget(max_head_len.max(0) as usize, max_chunk_bytes) {
        let mut stmt = tx.prepare(
            "SELECT memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
             FROM memory_content_versions WHERE memory_id = ?1",
        )?;
        for row in stmt.query_map([mem_id], map_memory_content_version_snap_row)? {
            check_record_budget(
                "memory_content_versions",
                mem_id,
                &SnapshotRecord::MemoryContentVersion(row?),
                max_chunk_bytes,
            )?;
        }
    }
    let retired_sample: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT dot_op_id FROM memory_retired_dots WHERE memory_id = ?1
             ORDER BY LENGTH(CAST(dot_op_id AS BLOB)) DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![mem_id, RETIRED_DOTS_SNAPSHOT_BLOCK_SIZE as i64],
            |r| r.get::<_, String>(0),
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let retired_len: usize = retired_sample.iter().map(String::len).sum();
    if might_exceed_snapshot_budget(retired_len, max_chunk_bytes) {
        let rec = SnapshotRecord::MemoryRetiredDotsBlock(MemoryRetiredDotsBlockSnapRow {
            memory_id: mem_id.to_string(),
            dot_op_ids: retired_sample,
        });
        check_record_budget("memory_retired_dots", mem_id, &rec, max_chunk_bytes)?;
    }
    Ok(())
}

fn check_asset_budget(
    tx: &Transaction<'_>,
    id: &str,
    uri: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let canonical = crate::apply::resolve_asset_canonical_id(tx, id)?;
    let target = tx
        .query_row(
            "SELECT id FROM assets WHERE id = ?1 OR uri = ?2 LIMIT 1",
            [&canonical, uri],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(asset_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "assets",
        &asset_id,
        "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                LENGTH(CAST(uri AS BLOB))+LENGTH(CAST(title AS BLOB))+\
                LENGTH(CAST(description AS BLOB))+LENGTH(CAST(source_url AS BLOB))+\
                LENGTH(CAST(remote_prefix AS BLOB))+LENGTH(CAST(schema_json AS BLOB))+\
                LENGTH(CAST(descriptor_json AS BLOB))+LENGTH(CAST(tags_json AS BLOB))+\
                LENGTH(CAST(derived_from_json AS BLOB))+LENGTH(CAST(provenance_json AS BLOB))
         FROM assets WHERE id = ?1",
        "SELECT id, scope_id, raw_scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size,
                object_count, etag, schema_json, descriptor_json, current_version,
                tags_json, derived_from_json, provenance_json, verification_status,
                revision, version_rank, hlc_sort, winner_op_id, created_at, updated_at, deleted
         FROM assets WHERE id = ?1",
        |r| Ok(SnapshotRecord::Asset(map_asset_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_recipe_budget(
    tx: &Transaction<'_>,
    id: &str,
    uri: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let target = tx
        .query_row(
            "SELECT id FROM recipes WHERE id = ?1 OR uri = ?2 LIMIT 1",
            [id, uri],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(recipe_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "recipes",
        &recipe_id,
        "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                LENGTH(CAST(uri AS BLOB))+LENGTH(CAST(title AS BLOB))+\
                LENGTH(CAST(description AS BLOB))+LENGTH(CAST(body AS BLOB))+\
                LENGTH(CAST(input_assets_json AS BLOB))+LENGTH(CAST(output_asset AS BLOB))+\
                LENGTH(CAST(assertions_json AS BLOB))+LENGTH(CAST(provenance_json AS BLOB))
         FROM recipes WHERE id = ?1",
        "SELECT id, scope_id, raw_scope_id, uri, title, description, tier, version, body,
                input_assets_json, output_asset, assertions_json, provenance_json,
                verification_status, revision, hlc_sort, winner_op_id, updated_at, deleted
         FROM recipes WHERE id = ?1",
        |r| Ok(SnapshotRecord::Recipe(map_recipe_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_knowledge_budget(
    tx: &Transaction<'_>,
    payload: &OpPayload,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    match payload {
        OpPayload::TodoUpsert { id, .. } => query_len_and_check(
            tx,
            "todos",
            id,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(title AS BLOB))+LENGTH(CAST(description AS BLOB))+\
                    LENGTH(CAST(blocker_reason AS BLOB))+LENGTH(CAST(tags_json AS BLOB))+\
                    LENGTH(CAST(attachments_json AS BLOB)) FROM todos WHERE id = ?1",
            "SELECT id, scope_id, raw_scope_id, workstream_id, title, description, status, priority,
                    due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort,
                    winner_op_id, created_at, updated_at, deleted FROM todos WHERE id = ?1",
            |r| Ok(SnapshotRecord::Todo(map_todo_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::LearningCapture { id, .. } | OpPayload::LearningUpdateStatus { id, .. } => {
            query_len_and_check(
                tx,
                "learnings",
                id,
                "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                        LENGTH(CAST(summary AS BLOB))+LENGTH(CAST(details AS BLOB))+\
                        LENGTH(CAST(why_reusable AS BLOB))+LENGTH(CAST(suggested_targets_json AS BLOB))+\
                        LENGTH(CAST(related_files_json AS BLOB))+LENGTH(CAST(see_also AS BLOB))+\
                        LENGTH(CAST(promoted_memory_ids_json AS BLOB)) FROM learnings WHERE id = ?1",
                "SELECT id, scope_id, raw_scope_id, external_dl_id, timestamp, source_workstream_id,
                        source_slug, source_sections, learning_type, pattern_key, summary,
                        details, why_reusable, suggested_targets_json, related_files_json,
                        see_also, status, promoted_memory_ids_json, hlc_sort FROM learnings WHERE id = ?1",
                |r| Ok(SnapshotRecord::Learning(map_learning_snap_row(r)?)),
                max_chunk_bytes,
            )
        }
        OpPayload::TimelineAppend { id, .. } => query_len_and_check(
            tx,
            "timeline_events",
            id,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(summary AS BLOB))+LENGTH(CAST(details AS BLOB))+\
                    LENGTH(CAST(files_json AS BLOB))+LENGTH(CAST(commit_sha AS BLOB))+\
                    LENGTH(CAST(metadata_json AS BLOB))
             FROM timeline_events WHERE id = ?1",
            "SELECT id, scope_id, raw_scope_id, timestamp, workstream_id, todo_id, kind, summary,
                    details, files_json, commit_sha, metadata_json FROM timeline_events WHERE id = ?1",
            |r| Ok(SnapshotRecord::TimelineEvent(map_timeline_event_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::RecipeUpsert { id, uri, .. } => {
            check_recipe_budget(tx, id, uri, max_chunk_bytes)
        }
        _ => Ok(()),
    }
}

fn check_memory_set_item_budget(
    tx: &Transaction<'_>,
    memory_id: &str,
    field: &str,
    value: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let mem_id = crate::apply::resolve_memory_canonical_id(tx, memory_id)?;
    if !might_exceed_snapshot_budget(mem_id.len() + field.len() + value.len(), max_chunk_bytes) {
        return Ok(());
    }
    if let Some(row) = tx
        .query_row(
            "SELECT memory_id, field, value, last_hlc, winner_op_id, deleted
             FROM memory_set_items WHERE memory_id = ?1 AND field = ?2 AND value = ?3",
            [mem_id.as_str(), field, value],
            map_memory_set_item_snap_row,
        )
        .optional()?
    {
        check_record_budget(
            "memory_set_items",
            &mem_id,
            &SnapshotRecord::MemorySetItem(row),
            max_chunk_bytes,
        )?;
    }
    Ok(())
}

fn check_memory_edge_budget(
    tx: &Transaction<'_>,
    src_id: &str,
    kind: &str,
    dst_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let canon_src = crate::apply::resolve_memory_canonical_id(tx, src_id)?;
    let canon_dst = crate::apply::resolve_memory_canonical_id(tx, dst_id)?;
    if !might_exceed_snapshot_budget(
        canon_src.len() + kind.len() + canon_dst.len(),
        max_chunk_bytes,
    ) {
        return Ok(());
    }
    if let Some(row) = tx
        .query_row(
            "SELECT src_id, kind, dst_id, last_hlc, winner_op_id, deleted
             FROM memory_edges WHERE src_id = ?1 AND kind = ?2 AND dst_id = ?3",
            [canon_src.as_str(), kind, canon_dst.as_str()],
            map_memory_edge_snap_row,
        )
        .optional()?
    {
        check_record_budget(
            "memory_edges",
            &canon_src,
            &SnapshotRecord::MemoryEdge(row),
            max_chunk_bytes,
        )?;
    }
    Ok(())
}

fn check_graph_link_budget(
    tx: &Transaction<'_>,
    payload: &OpPayload,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    match payload {
        OpPayload::MemorySetAdd {
            memory_id,
            field,
            value,
        }
        | OpPayload::MemorySetRemove {
            memory_id,
            field,
            value,
        } => check_memory_set_item_budget(tx, memory_id, field.as_str(), value, max_chunk_bytes),
        OpPayload::EdgeAdd {
            src_id,
            kind,
            dst_id,
        }
        | OpPayload::EdgeRemove {
            src_id,
            kind,
            dst_id,
        } => check_memory_edge_budget(tx, src_id, kind.as_str(), dst_id, max_chunk_bytes),
        _ => Ok(()),
    }
}

fn check_reflection_and_daily_budget(
    tx: &Transaction<'_>,
    payload: &OpPayload,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    match payload {
        OpPayload::ReflectionProposalUpsert { id, .. }
        | OpPayload::ReflectionProposalResolve { id, .. } => query_len_and_check(
            tx,
            "reflection_proposals",
            id,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(title AS BLOB))+LENGTH(CAST(rationale AS BLOB))+\
                    LENGTH(CAST(target_memory_key AS BLOB))+LENGTH(CAST(payload_json AS BLOB))+\
                    LENGTH(CAST(source_trace_ids_json AS BLOB))+\
                    LENGTH(CAST(source_learning_ids_json AS BLOB))+\
                    LENGTH(CAST(source_turn_refs_json AS BLOB))
             FROM reflection_proposals WHERE id = ?1",
            "SELECT id, scope_id, raw_scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at, hlc_sort
             FROM reflection_proposals WHERE id = ?1",
            |r| Ok(SnapshotRecord::ReflectionProposal(map_reflection_proposal_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::DreamRunUpsert { run_id, .. } => query_len_and_check(
            tx,
            "dream_runs",
            run_id,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(sessions_covered_json AS BLOB))+\
                    LENGTH(CAST(session_watermarks_json AS BLOB))+LENGTH(CAST(notes AS BLOB))
             FROM dream_runs WHERE run_id = ?1",
            "SELECT run_id, scope_id, raw_scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at FROM dream_runs WHERE run_id = ?1",
            |r| Ok(SnapshotRecord::DreamRun(map_dream_run_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::DailyNoteUpsert { date, .. } => query_len_and_check(
            tx,
            "daily_notes",
            date,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(headline AS BLOB))+LENGTH(CAST(summary AS BLOB))+\
                    LENGTH(CAST(user_notes AS BLOB))+LENGTH(CAST(highlights_json AS BLOB))+\
                    LENGTH(CAST(tags_json AS BLOB)) FROM daily_notes WHERE date = ?1",
            "SELECT date, scope_id, raw_scope_id, headline, summary, user_notes,
                    highlights_json, tags_json, revision, hlc_sort, updated_at
             FROM daily_notes WHERE date = ?1",
            |r| Ok(SnapshotRecord::DailyNote(map_daily_note_snap_row(r)?)),
            max_chunk_bytes,
        ),
        _ => Ok(()),
    }
}

fn check_eval_case_budget(
    tx: &Transaction<'_>,
    id: &str,
    case_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let target = tx
        .query_row(
            "SELECT id FROM eval_cases WHERE id = ?1 OR case_id = ?2 LIMIT 1",
            [id, case_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let Some(eval_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "eval_cases",
        &eval_id,
        "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                LENGTH(CAST(case_id AS BLOB))+LENGTH(CAST(description AS BLOB))+\
                LENGTH(CAST(question AS BLOB))+LENGTH(CAST(current_answer_json AS BLOB))+\
                LENGTH(CAST(answer_history_json AS BLOB))+LENGTH(CAST(evidence_json AS BLOB))+\
                LENGTH(CAST(diagnostics_json AS BLOB))+LENGTH(CAST(tags_json AS BLOB))
         FROM eval_cases WHERE id = ?1",
        "SELECT id, scope_id, raw_scope_id, case_id, suite, case_type, status, description, question,
                active_answer_id, current_answer_json, answer_history_json,
                evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at
         FROM eval_cases WHERE id = ?1",
        |r| Ok(SnapshotRecord::EvalCase(map_eval_case_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_eval_and_daily_budget(
    tx: &Transaction<'_>,
    payload: &OpPayload,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    match payload {
        OpPayload::EvalCaseUpsert { id, case_id, .. } => {
            check_eval_case_budget(tx, id, case_id, max_chunk_bytes)
        }
        OpPayload::EvalRunAppend { run_id, .. } => query_len_and_check(
            tx,
            "eval_runs",
            run_id,
            "SELECT LENGTH(CAST(scope_id AS BLOB))+LENGTH(CAST(raw_scope_id AS BLOB))+\
                    LENGTH(CAST(summary_json AS BLOB)) FROM eval_runs WHERE run_id = ?1",
            "SELECT run_id, case_id, scope_id, raw_scope_id, verdict, trace_id, summary_json, ran_at
             FROM eval_runs WHERE run_id = ?1",
            |r| Ok(SnapshotRecord::EvalRun(map_eval_run_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::RecallTraceUpsert { trace_id, .. } => {
            query_len_and_check(
                tx,
                "recall_traces",
                trace_id,
                "SELECT LENGTH(CAST(question AS BLOB))+LENGTH(CAST(steps_json AS BLOB))+\
                        LENGTH(CAST(notes AS BLOB))+LENGTH(CAST(missing_target AS BLOB))
                 FROM recall_traces WHERE trace_id = ?1",
                "SELECT trace_id, session_id, question, steps_json, outcome, notes,
                        missing_target, created_at, updated_at FROM recall_traces WHERE trace_id = ?1",
                |r| Ok(SnapshotRecord::RecallTrace(map_recall_trace_snap_row(r)?)),
                max_chunk_bytes,
            )?;
            check_activation_trace_facts_budget(tx, trace_id, max_chunk_bytes)
        }
        other => check_reflection_and_daily_budget(tx, other, max_chunk_bytes),
    }
}

fn check_activation_trace_facts_budget(
    tx: &Transaction<'_>,
    trace_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let max_target_len: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(LENGTH(CAST(trace_id AS BLOB))+LENGTH(CAST(raw_target AS BLOB))), 0)
             FROM activation_trace_targets WHERE trace_id = ?1",
            [trace_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if might_exceed_snapshot_budget(max_target_len.max(0) as usize, max_chunk_bytes) {
        let mut stmt = tx.prepare(
            "SELECT trace_id, raw_target FROM activation_trace_targets WHERE trace_id = ?1",
        )?;
        for row in stmt.query_map([trace_id], map_activation_trace_target_snap_row)? {
            let r = row?;
            let target = r.raw_target.clone();
            check_record_budget(
                "activation_trace_targets",
                trace_id,
                &SnapshotRecord::ActivationTraceTarget(r),
                max_chunk_bytes,
            )?;
            let days: Vec<String> = {
                let mut dstmt = tx.prepare_cached(
                    "SELECT day_utc FROM activation_citation_days WHERE raw_target = ?1
                     ORDER BY day_utc ASC LIMIT ?2",
                )?;
                let rows = dstmt.query_map(
                    rusqlite::params![&target, ACTIVATION_DAYS_SNAPSHOT_BLOCK_SIZE as i64],
                    |r| r.get::<_, String>(0),
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            if !days.is_empty() {
                let rec = SnapshotRecord::ActivationCitationDaysBlock(
                    ActivationCitationDaysBlockSnapRow {
                        raw_target: target.clone(),
                        days_utc: days,
                    },
                );
                check_record_budget("activation_citation_days", &target, &rec, max_chunk_bytes)?;
            }
        }
    }
    Ok(())
}

fn check_entity_tombstone_budget(
    tx: &Transaction<'_>,
    entity_kind: &str,
    entity_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let Some(raw_len) = tx
        .query_row(
            "SELECT LENGTH(CAST(entity_kind AS BLOB))+LENGTH(CAST(entity_id AS BLOB))+\
                    LENGTH(CAST(natural_key AS BLOB))+LENGTH(CAST(payload_json AS BLOB))
             FROM entity_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
            [entity_kind, entity_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if !might_exceed_snapshot_budget(raw_len.max(0) as usize, max_chunk_bytes) {
        return Ok(());
    }
    if let Some(row) = tx
        .query_row(
            "SELECT entity_kind, entity_id, natural_key, hlc_sort, source_op_id,
                    terminal_status, pruned_through_hlc, payload_json, updated_at
             FROM entity_tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
            [entity_kind, entity_id],
            map_entity_tombstone_snap_row,
        )
        .optional()?
    {
        let label = format!("{entity_kind}:{entity_id}");
        check_record_budget(
            "entity_tombstones",
            &label,
            &SnapshotRecord::EntityTombstone(row),
            max_chunk_bytes,
        )?;
    }
    Ok(())
}

fn check_transcript_session_budget(
    tx: &Transaction<'_>,
    session_id: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    query_len_and_check(
        tx,
        "transcript_sessions",
        session_id,
        "SELECT LENGTH(CAST(session_id AS BLOB))+LENGTH(CAST(scope_id AS BLOB))+\
                LENGTH(CAST(raw_scope_id AS BLOB))+LENGTH(CAST(host AS BLOB))+\
                LENGTH(CAST(cwd AS BLOB))+LENGTH(CAST(repo_root AS BLOB))+\
                COALESCE(LENGTH(CAST(workstream_id AS BLOB)), 0)
         FROM transcript_sessions WHERE session_id = ?1",
        "SELECT session_id, scope_id, raw_scope_id, host, cwd, repo_root, workstream_id,
                turn_count, user_turn_count, signal_count, dreamed_up_to_turn, first_ts,
                last_ts, purged FROM transcript_sessions WHERE session_id = ?1",
        |r| Ok(SnapshotRecord::TranscriptSession(map_transcript_session_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_transcript_remote_object_budget(
    tx: &Transaction<'_>,
    destination_id: &str,
    remote_key: &str,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let Some(raw_len) = tx
        .query_row(
            "SELECT LENGTH(CAST(destination_id AS BLOB))+LENGTH(CAST(remote_key AS BLOB))+\
                    LENGTH(CAST(session_id AS BLOB))+LENGTH(CAST(chunk_id AS BLOB))+\
                    LENGTH(CAST(blake3_hash AS BLOB))+LENGTH(CAST(key_fingerprint AS BLOB))
             FROM transcript_remote_objects WHERE destination_id = ?1 AND remote_key = ?2",
            [destination_id, remote_key],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if !might_exceed_snapshot_budget(raw_len.max(0) as usize, max_chunk_bytes) {
        return Ok(());
    }
    if let Some(row) = tx
        .query_row(
            "SELECT destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted,
                    deleted, state, key_fingerprint, updated_at
             FROM transcript_remote_objects WHERE destination_id = ?1 AND remote_key = ?2",
            [destination_id, remote_key],
            map_transcript_remote_object_snap_row,
        )
        .optional()?
    {
        let label = format!("{destination_id}:{remote_key}");
        check_record_budget(
            "transcript_remote_objects",
            &label,
            &SnapshotRecord::TranscriptRemoteObject(row),
            max_chunk_bytes,
        )?;
    }
    Ok(())
}

fn check_tombstone_and_transcript_budget(
    tx: &Transaction<'_>,
    payload: &OpPayload,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    match payload {
        OpPayload::WorkstreamDelete { id, .. } => {
            let canon = crate::apply::resolve_workstream_canonical_id(tx, id)?;
            check_entity_tombstone_budget(tx, crate::apply::KIND_WORKSTREAM, &canon, max_chunk_bytes)
        }
        OpPayload::TodoDelete { id, .. } => {
            check_entity_tombstone_budget(tx, crate::apply::KIND_TODO, id, max_chunk_bytes)
        }
        OpPayload::AssetDelete { id, .. } => {
            let canon = crate::apply::resolve_asset_canonical_id(tx, id)?;
            check_entity_tombstone_budget(tx, crate::apply::KIND_ASSET, &canon, max_chunk_bytes)
        }
        OpPayload::ScopeMerged { from_scope, .. } => query_len_and_check(
            tx,
            "scope_redirects",
            from_scope,
            "SELECT LENGTH(CAST(from_scope AS BLOB))+LENGTH(CAST(to_scope AS BLOB))+\
                    LENGTH(CAST(source_op_id AS BLOB))
             FROM scope_redirects WHERE from_scope = ?1",
            "SELECT from_scope, to_scope, hlc_sort, source_op_id, updated_at
             FROM scope_redirects WHERE from_scope = ?1",
            |r| Ok(SnapshotRecord::ScopeRedirect(map_scope_redirect_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::TranscriptChunkRecorded {
            chunk_id,
            session_id,
            ..
        } => {
            check_transcript_session_budget(tx, session_id, max_chunk_bytes)?;
            query_len_and_check(
                tx,
                "transcript_chunks",
                chunk_id,
                "SELECT LENGTH(CAST(chunk_id AS BLOB))+LENGTH(CAST(session_id AS BLOB))+\
                        LENGTH(CAST(blob_rel_path AS BLOB))+LENGTH(CAST(blake3_hash AS BLOB))+\
                        COALESCE(LENGTH(CAST(raw_workstream_id AS BLOB)), 0)+\
                        LENGTH(CAST(user_turn_bitmap AS BLOB))+\
                        LENGTH(CAST(signal_turn_bitmap AS BLOB))
                 FROM transcript_chunks WHERE chunk_id = ?1",
                "SELECT chunk_id, session_id, blob_rel_path, blake3_hash, start_turn_index,
                        end_turn_index, turn_count, user_turn_count, signal_count,
                        raw_workstream_id, user_turn_bitmap, signal_turn_bitmap, created_at
                 FROM transcript_chunks WHERE chunk_id = ?1",
                |r| Ok(SnapshotRecord::TranscriptChunk(map_transcript_chunk_snap_row(r)?)),
                max_chunk_bytes,
            )
        }
        OpPayload::TranscriptSessionPurged { session_id, .. } => {
            check_transcript_session_budget(tx, session_id, max_chunk_bytes)
        }
        OpPayload::TranscriptRemoteObjectRecorded {
            destination_id,
            remote_key,
            ..
        }
        | OpPayload::TranscriptRemoteObjectDeleted {
            destination_id,
            remote_key,
            ..
        } => check_transcript_remote_object_budget(tx, destination_id, remote_key, max_chunk_bytes),
        _ => Ok(()),
    }
}

pub(crate) fn validate_committed_rows_fit_snapshot_budget(
    tx: &Transaction<'_>,
    envelopes: &[OpEnvelope],
    budget: PersistenceBudget,
) -> Result<()> {
    validate_committed_rows_fit_snapshot_budget_inner(
        tx,
        envelopes,
        SnapshotRecordBudget::from_persistence(budget),
    )
}

#[cfg(test)]
pub(crate) fn validate_committed_rows_fit_snapshot_budget_limit(
    tx: &Transaction<'_>,
    envelopes: &[OpEnvelope],
    max_chunk_bytes: usize,
) -> Result<()> {
    validate_committed_rows_fit_snapshot_budget_inner(
        tx,
        envelopes,
        SnapshotRecordBudget::uniform(max_chunk_bytes),
    )
}

fn validate_committed_rows_fit_snapshot_budget_inner(
    tx: &Transaction<'_>,
    envelopes: &[OpEnvelope],
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    for env in envelopes {
        match &env.payload {
            OpPayload::WorkstreamUpsert { id, slug, .. } => {
                check_workstream_budget(tx, id, slug, max_chunk_bytes)?;
            }
            OpPayload::WorkstreamAddRef {
                workstream_id,
                name,
                ..
            } => {
                check_workstream_ref_budget(tx, workstream_id, name, max_chunk_bytes)?;
            }
            OpPayload::MemoryUpsert { id, key, .. } => {
                check_memory_budget(tx, id, key, max_chunk_bytes)?;
            }
            OpPayload::AssetUpsert { id, uri, .. } => {
                check_asset_budget(tx, id, uri, max_chunk_bytes)?;
            }
            OpPayload::TodoUpsert { .. }
            | OpPayload::LearningCapture { .. }
            | OpPayload::LearningUpdateStatus { .. }
            | OpPayload::TimelineAppend { .. }
            | OpPayload::RecipeUpsert { .. } => {
                check_knowledge_budget(tx, &env.payload, max_chunk_bytes)?;
            }
            OpPayload::EvalCaseUpsert { .. }
            | OpPayload::EvalRunAppend { .. }
            | OpPayload::RecallTraceUpsert { .. }
            | OpPayload::ReflectionProposalUpsert { .. }
            | OpPayload::ReflectionProposalResolve { .. }
            | OpPayload::DreamRunUpsert { .. }
            | OpPayload::DailyNoteUpsert { .. } => {
                check_eval_and_daily_budget(tx, &env.payload, max_chunk_bytes)?;
            }
            OpPayload::MemorySetAdd { .. }
            | OpPayload::MemorySetRemove { .. }
            | OpPayload::EdgeAdd { .. }
            | OpPayload::EdgeRemove { .. } => {
                check_graph_link_budget(tx, &env.payload, max_chunk_bytes)?;
            }
            OpPayload::WorkstreamDelete { .. }
            | OpPayload::TodoDelete { .. }
            | OpPayload::AssetDelete { .. }
            | OpPayload::ScopeMerged { .. }
            | OpPayload::TranscriptChunkRecorded { .. }
            | OpPayload::TranscriptSessionPurged { .. }
            | OpPayload::TranscriptRemoteObjectRecorded { .. }
            | OpPayload::TranscriptRemoteObjectDeleted { .. } => {
                check_tombstone_and_transcript_budget(tx, &env.payload, max_chunk_bytes)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::apply_ops_batch_in_tx;
    use crate::schema::configure_and_init;
    use kernel_core::hlc::Hlc;
    use kernel_core::ops::ActorRef;
    use rusqlite::Connection;

    #[test]
    fn exact_snapshot_budget_catches_json_escaping_and_newline_overflow() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();

        // Raw string of 200 control chars (\x01) is 200 bytes raw, but escapes to 1200 bytes (\u0001) in JSON!
        let escaped_body = "\x01".repeat(200);
        let env = OpEnvelope {
            op_id: "op_escape_1".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_000, 0, "rep_budget"),
            replica_id: "rep_budget".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::TimelineAppend {
                id: "tml_escape".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "escape test".into(),
                details: escaped_body,
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
            },
        };
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&env)).unwrap();

        let row = tx
            .query_row(
                "SELECT id, scope_id, raw_scope_id, timestamp, workstream_id, todo_id, kind, summary,
                        details, files_json, commit_sha, metadata_json
                 FROM timeline_events WHERE id = 'tml_escape'",
                [],
                map_timeline_event_snap_row,
            )
            .unwrap();
        let exact = exact_snapshot_record_jsonl_bytes(&SnapshotRecord::TimelineEvent(row)).unwrap();
        assert!(exact > 1200, "expected escaped JSONL length > 1200, got {}", exact);

        // Exact limit passes; 1 byte below exact limit (the trailing '\n') fails closed!
        validate_committed_rows_fit_snapshot_budget_limit(&tx, std::slice::from_ref(&env), exact)
            .unwrap();
        let err = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env),
            exact - 1,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeds hard snapshot chunk limit"));
    }

    #[test]
    fn exact_snapshot_budget_verifies_every_entity_table_sql_and_serializer() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let payloads = vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_b1".into(),
                slug: "ws-b1".into(),
                title: "Budget WS".into(),
                status: "active".into(),
                goal: "Verify SQL".into(),
                current_state: "ok".into(),
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                cautions: vec![],
                provenance: serde_json::json!({}),
                repo_refs: vec![],
                canvas_layout: serde_json::json!({}),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_b1".into(),
                workstream_id: "ws_b1".into(),
                name: "report".into(),
                description: "desc".into(),
                kind: "report".into(),
                content_md: "# Report".into(),
                metadata: serde_json::json!({}),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::MemoryUpsert {
                id: "mem_b1".into(),
                key: "demo.b1".into(),
                name: "b1".into(),
                title: "B1".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "d".into(),
                body: "body".into(),
                base_op_id: "dot:op_prev_retired".into(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: "2026-01-15T00:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: serde_json::json!({}),
            },
            OpPayload::AssetUpsert {
                id: "ast_b1".into(),
                uri: "data://shared/demo/b1".into(),
                title: "B1".into(),
                description: "d".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "abc".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 16,
                object_count: 1,
                etag: "e1".into(),
                schema: serde_json::json!({}),
                descriptor: Default::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: serde_json::json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::TodoUpsert {
                id: "tod_b1".into(),
                workstream_id: Some("ws_b1".into()),
                title: "Todo B1".into(),
                description: "d".into(),
                status: "pending".into(),
                priority: 2,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::LearningCapture {
                id: "lrn_b1".into(),
                external_dl_id: None,
                timestamp: "2026-01-15T00:00:00Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "p1".into(),
                summary: "sum".into(),
                details: "det".into(),
                why_reusable: "why".into(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
            OpPayload::RecipeUpsert {
                id: "rcp_b1".into(),
                uri: "recipe://demo/b1".into(),
                title: "R1".into(),
                description: "d".into(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: serde_json::json!([]),
                provenance: serde_json::json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::EvalCaseUpsert {
                id: "evc_b1".into(),
                case_id: "case_b1".into(),
                suite: "demo".into(),
                case_type: "retrieval".into(),
                status: "active".into(),
                description: "d".into(),
                question: "q".into(),
                active_answer_id: "a1".into(),
                current_answer: serde_json::json!({}),
                answer_history: serde_json::json!([]),
                evidence: serde_json::json!([]),
                diagnostics: serde_json::json!({}),
                tags: vec![],
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::EvalRunAppend {
                run_id: "evr_b1".into(),
                case_id: "case_b1".into(),
                verdict: "pass".into(),
                trace_id: String::new(),
                summary: serde_json::json!({}),
                ran_at: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::RecallTraceUpsert {
                trace_id: "trc_b1".into(),
                session_id: Some("ses_b1".into()),
                question: "q".into(),
                step: Some(serde_json::json!({"kind": "get_batch", "day": "2026-01-15", "keys": ["demo.b1"]})),
                outcome: Some("helpful".into()),
                notes: Some("n".into()),
                missing_target: None,
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::ReflectionProposalUpsert {
                id: "prp_b1".into(),
                kind: "prune_memory".into(),
                status: "pending".into(),
                title: "P1".into(),
                rationale: "r".into(),
                target_memory_key: "demo.b1".into(),
                payload: serde_json::json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::DreamRunUpsert {
                run_id: "drm_b1".into(),
                mode: "host_cli".into(),
                status: "running".into(),
                executor: "agent".into(),
                lease_expires_at: "2099-01-01T00:00:00Z".into(),
                sessions_covered: vec![],
                session_watermarks: std::collections::BTreeMap::new(),
                turns_scanned: 0,
                proposals_created: 0,
                notes: "n".into(),
                started_at: "2026-01-15T00:00:00Z".into(),
                completed_at: None,
            },
            OpPayload::DailyNoteUpsert {
                date: "2026-01-15".into(),
                headline: "H1".into(),
                summary: "S1".into(),
                user_notes: "N1".into(),
                highlights: vec![],
                tags: vec![],
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::MemorySetAdd {
                memory_id: "mem_b1".into(),
                field: kernel_core::models::MemorySetField::Tags,
                value: "tag_b1".into(),
            },
            OpPayload::MemorySetRemove {
                memory_id: "mem_b1".into(),
                field: kernel_core::models::MemorySetField::Tags,
                value: "tag_removed_never_existed".into(),
            },
            OpPayload::EdgeAdd {
                src_id: "mem_b1".into(),
                kind: kernel_core::models::EdgeKind::Related,
                dst_id: "mem_b2".into(),
            },
            OpPayload::EdgeRemove {
                src_id: "mem_b1".into(),
                kind: kernel_core::models::EdgeKind::Related,
                dst_id: "mem_b3_removed".into(),
            },
            OpPayload::WorkstreamDelete {
                id: "ws_del_b1".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::TodoDelete {
                id: "tod_del_b1".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::AssetDelete {
                id: "ast_del_b1".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::ScopeMerged {
                from_scope: "project:demo-lab-old".into(),
                to_scope: "project:demo-lab".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            },
            OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_b1".into(),
                session_id: "sess_b1".into(),
                host: "codex".into(),
                workstream_id: None,
                cwd: "/workspace/demo-lab".into(),
                repo_root: "/workspace/demo-lab".into(),
                blob_rel_path: "blobs/transcripts/sess_b1/chk_b1.zst".into(),
                blake3_hash: "0123456789abcdef".into(),
                start_turn_index: 0,
                end_turn_index: 1,
                turn_count: 2,
                user_turn_count: 1,
                signal_count: 1,
                user_turn_bitmap: "10".into(),
                signal_turn_bitmap: "01".into(),
                first_ts: "2026-01-15T00:00:00Z".into(),
                last_ts: "2026-01-15T00:00:01Z".into(),
                timestamp: "2026-01-15T00:00:01Z".into(),
            },
            OpPayload::TranscriptSessionPurged {
                session_id: "sess_purged_b1".into(),
                timestamp: "2026-01-15T00:00:02Z".into(),
            },
            OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "sess_b1".into(),
                chunk_id: "chk_b1".into(),
                destination_id: "dest_b1".into(),
                remote_key: "transcripts/sess_b1/chk_b1.zst".into(),
                blake3_hash: "0123456789abcdef".into(),
                encrypted: false,
                state: Some("uploaded".into()),
                key_fingerprint: None,
                timestamp: "2026-01-15T00:00:03Z".into(),
            },
            OpPayload::TranscriptRemoteObjectDeleted {
                destination_id: "dest_b1".into(),
                remote_key: "transcripts/sess_b1/chk_b1_del.zst".into(),
                state: Some("delete_confirmed".into()),
                timestamp: "2026-01-15T00:00:04Z".into(),
            },
        ];
        let envs: Vec<OpEnvelope> = payloads
            .into_iter()
            .enumerate()
            .map(|(i, payload)| OpEnvelope {
                op_id: format!("op_all_{i}"),
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
                hlc: Hlc::new(1_768_435_200_000 + i as i64, 0, "rep_b"),
                replica_id: "rep_b".into(),
                scope_id: "personal".into(),
                actor: ActorRef::default(),
                payload,
            })
            .collect();
        let tx = conn.transaction().unwrap();
        // Before applying rows, budget checks on absent rows return Ok cleanly (fast no-op)
        validate_committed_rows_fit_snapshot_budget_limit(&tx, &envs, 64).unwrap();
        apply_ops_batch_in_tx(&tx, &envs).unwrap();
        // Large limit skips exact measurement cleanly via fast SQLite LENGTH gate
        validate_committed_rows_fit_snapshot_budget_limit(&tx, &envs, 1024 * 1024).unwrap();
        // Passes under generous limit (still exercises exact row SQL + SnapshotRecord serialization because
        // 4096 * 6 = 24576 >= 16384 triggers the exact measurement path for every row!)
        validate_committed_rows_fit_snapshot_budget_limit(&tx, &envs, 16_384).unwrap();
        // Every single entity type fails closed under a tiny 64-byte limit
        for env in &envs {
            let err = validate_committed_rows_fit_snapshot_budget_limit(
                &tx,
                std::slice::from_ref(env),
                64,
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("exceeds hard snapshot chunk limit"),
                "entity {:?} unexpected err: {}",
                env.op_id,
                err
            );
        }
    }
}
