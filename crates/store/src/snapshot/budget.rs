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

/// Build a null-safe SQLite byte-length sum expression over every replayed column declared in
/// `REPLAYED_TABLE_SPECS` for `table` (minus `exclude_cols`), preventing hand-maintained column
/// drift and SQLite `LENGTH(CAST(NULL AS BLOB))` sum poisoning (`S2_04`).
fn replayed_len_expr(table: &str, exclude_cols: &[&str]) -> String {
    let spec = crate::replay_specs::REPLAYED_TABLE_SPECS
        .iter()
        .find(|s| s.name == table)
        .expect("budget table must exist in REPLAYED_TABLE_SPECS");
    spec.replayed_cols
        .iter()
        .filter(|c| !exclude_cols.contains(c))
        .map(|c| format!("COALESCE(LENGTH(CAST(\"{c}\" AS BLOB)), 0)"))
        .collect::<Vec<_>>()
        .join("+")
}

fn replayed_len_sql(table: &str, pk_where: &str, exclude_cols: &[&str]) -> String {
    format!(
        "SELECT {} FROM \"{}\" WHERE {}",
        replayed_len_expr(table, exclude_cols),
        table,
        pk_where
    )
}

fn query_len_and_check(
    tx: &Transaction<'_>,
    table: &str,
    pk_col: &str,
    key: &str,
    row_sql: &str,
    mapper: fn(&rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRecord>,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let len_sql = replayed_len_sql(table, &format!("\"{pk_col}\" = ?1"), &[]);
    let Some(raw_len) = tx
        .query_row(&len_sql, [key], |r| r.get::<_, i64>(0))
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
    let tomb_id = target.as_deref().unwrap_or(canonical.as_str());
    check_entity_tombstone_budget(tx, crate::apply::KIND_WORKSTREAM, tomb_id, max_chunk_bytes)?;
    if tomb_id != canonical {
        check_entity_tombstone_budget(
            tx,
            crate::apply::KIND_WORKSTREAM,
            &canonical,
            max_chunk_bytes,
        )?;
    }
    let Some(ws_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "workstreams",
        "id",
        &ws_id,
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
    let len_sql = replayed_len_sql("workstream_refs", "workstream_id = ?1 AND name = ?2", &[]);
    let Some(raw_len) = tx
        .query_row(&len_sql, [&ws_id, name], |r| r.get::<_, i64>(0))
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
    let len_sql = replayed_len_sql("memories", "id = ?1", &["conflict_branches_json"]);
    let Some(raw_len) = tx
        .query_row(&len_sql, [&mem_id], |r| r.get::<_, i64>(0))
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
    let head_len_sql = format!(
        "SELECT COALESCE(MAX({}), 0) FROM memory_content_versions WHERE memory_id = ?1",
        replayed_len_expr("memory_content_versions", &[])
    );
    let max_head_len: i64 = tx.query_row(&head_len_sql, [mem_id], |r| r.get(0))?;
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
    let tomb_id = target.as_deref().unwrap_or(canonical.as_str());
    check_entity_tombstone_budget(tx, crate::apply::KIND_ASSET, tomb_id, max_chunk_bytes)?;
    if tomb_id != canonical {
        check_entity_tombstone_budget(tx, crate::apply::KIND_ASSET, &canonical, max_chunk_bytes)?;
    }
    let Some(asset_id) = target else {
        return Ok(());
    };
    query_len_and_check(
        tx,
        "assets",
        "id",
        &asset_id,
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
        "id",
        &recipe_id,
        "SELECT id, scope_id, raw_scope_id, uri, title, description, tier, version, body,
                input_assets_json, output_asset, assertions_json, provenance_json,
                verification_status, revision, hlc_sort, winner_op_id, updated_at, deleted
         FROM recipes WHERE id = ?1",
        |r| Ok(SnapshotRecord::Recipe(map_recipe_snap_row(r)?)),
        max_chunk_bytes,
    )
}

fn check_learning_budget(
    tx: &Transaction<'_>,
    id: &str,
    external_dl_id: Option<&str>,
    max_chunk_bytes: SnapshotRecordBudget,
) -> Result<()> {
    let canonical = crate::apply::resolve_learning_canonical_id(tx, id)?;
    let norm_dl = external_dl_id.map(str::trim).filter(|s| !s.is_empty());
    let target = tx
        .query_row(
            "SELECT id FROM learnings WHERE id = ?1 OR (?2 IS NOT NULL AND external_dl_id = ?2) LIMIT 1",
            rusqlite::params![&canonical, norm_dl],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let check_id = target.as_deref().unwrap_or(canonical.as_str());
    check_entity_tombstone_budget(tx, crate::apply::KIND_LEARNING, check_id, max_chunk_bytes)?;
    if check_id != canonical {
        check_entity_tombstone_budget(
            tx,
            crate::apply::KIND_LEARNING,
            &canonical,
            max_chunk_bytes,
        )?;
    }
    if let Some(lrn_id) = target {
        query_len_and_check(
            tx,
            "learnings",
            "id",
            &lrn_id,
            "SELECT id, scope_id, raw_scope_id, external_dl_id, timestamp, source_workstream_id,
                    source_slug, source_sections, learning_type, pattern_key, summary,
                    details, why_reusable, suggested_targets_json, related_files_json,
                    see_also, status, promoted_memory_ids_json, hlc_sort FROM learnings WHERE id = ?1",
            |r| Ok(SnapshotRecord::Learning(map_learning_snap_row(r)?)),
            max_chunk_bytes,
        )?;
    }
    Ok(())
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
            "id",
            id,
            "SELECT id, scope_id, raw_scope_id, workstream_id, title, description, status, priority,
                    due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort,
                    winner_op_id, created_at, updated_at, deleted FROM todos WHERE id = ?1",
            |r| Ok(SnapshotRecord::Todo(map_todo_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::LearningCapture {
            id, external_dl_id, ..
        } => check_learning_budget(tx, id, external_dl_id.as_deref(), max_chunk_bytes),
        OpPayload::LearningUpdateStatus { id, .. } => {
            check_learning_budget(tx, id, None, max_chunk_bytes)
        }
        OpPayload::TimelineAppend { id, .. } => query_len_and_check(
            tx,
            "timeline_events",
            "id",
            id,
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
        | OpPayload::ReflectionProposalResolve { id, .. } => {
            check_entity_tombstone_budget(
                tx,
                crate::apply::KIND_REFLECTION_PROPOSAL,
                id,
                max_chunk_bytes,
            )?;
            query_len_and_check(
                tx,
                "reflection_proposals",
                "id",
                id,
                "SELECT id, scope_id, raw_scope_id, kind, status, title, rationale, target_memory_key,
                        payload_json, source_trace_ids_json, source_learning_ids_json,
                        source_turn_refs_json, dream_run_id, created_at, resolved_at, hlc_sort
                 FROM reflection_proposals WHERE id = ?1",
                |r| Ok(SnapshotRecord::ReflectionProposal(map_reflection_proposal_snap_row(r)?)),
                max_chunk_bytes,
            )
        }
        OpPayload::DreamRunUpsert { run_id, .. } => query_len_and_check(
            tx,
            "dream_runs",
            "run_id",
            run_id,
            "SELECT run_id, scope_id, raw_scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at FROM dream_runs WHERE run_id = ?1",
            |r| Ok(SnapshotRecord::DreamRun(map_dream_run_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::DailyNoteUpsert { date, .. } => query_len_and_check(
            tx,
            "daily_notes",
            "date",
            date,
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
        "id",
        &eval_id,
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
            "run_id",
            run_id,
            "SELECT run_id, case_id, scope_id, raw_scope_id, verdict, trace_id, summary_json, ran_at
             FROM eval_runs WHERE run_id = ?1",
            |r| Ok(SnapshotRecord::EvalRun(map_eval_run_snap_row(r)?)),
            max_chunk_bytes,
        ),
        OpPayload::RecallTraceUpsert { trace_id, .. } => {
            query_len_and_check(
                tx,
                "recall_traces",
                "trace_id",
                trace_id,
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
    let target_len_sql = format!(
        "SELECT COALESCE(MAX({}), 0) FROM activation_trace_targets WHERE trace_id = ?1",
        replayed_len_expr("activation_trace_targets", &[])
    );
    let max_target_len: i64 = tx.query_row(&target_len_sql, [trace_id], |r| r.get(0))?;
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
    let len_sql = replayed_len_sql(
        "entity_tombstones",
        "entity_kind = ?1 AND entity_id = ?2",
        &[],
    );
    let Some(raw_len) = tx
        .query_row(&len_sql, [entity_kind, entity_id], |r| r.get::<_, i64>(0))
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
        "session_id",
        session_id,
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
    let len_sql = replayed_len_sql(
        "transcript_remote_objects",
        "destination_id = ?1 AND remote_key = ?2",
        &[],
    );
    let Some(raw_len) = tx
        .query_row(&len_sql, [destination_id, remote_key], |r| r.get::<_, i64>(0))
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
            "from_scope",
            from_scope,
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
                "chunk_id",
                chunk_id,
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

    #[test]
    fn s2_04_budget_catches_aliased_learnings_tombstones_and_nullable_columns() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();

        // 1. Learning alias + external_dl_id collision: `lrn_z` aliases to `lrn_a` via `DL-budget-1`,
        //    and a huge `pattern_key` (previously omitted column!) + huge `promoted_memory_ids`
        //    tombstone payload via losing alias `lrn_z` MUST fail closed!
        let env_cap_a = OpEnvelope {
            op_id: "op_s204_a".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_100, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::LearningCapture {
                id: "lrn_a".into(),
                external_dl_id: Some("DL-budget-1".into()),
                timestamp: "2026-01-15T00:00:00Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "p".into(),
                summary: "base".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
        };
        let env_cap_z = OpEnvelope {
            op_id: "op_s204_z".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_200, 0, "rep_b"),
            replica_id: "rep_b".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::LearningCapture {
                id: "lrn_z".into(),
                external_dl_id: Some("DL-budget-1".into()),
                timestamp: "2026-01-15T00:00:01Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "K".repeat(12_000),
                summary: "short".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
        };
        apply_ops_batch_in_tx(&tx, &[env_cap_a, env_cap_z.clone()]).unwrap();
        // `lrn_z` merged into `lrn_a`; checking with limit 8_000 MUST catch the oversized `pattern_key` on `lrn_a`!
        let err_cap = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_cap_z),
            8_000,
        )
        .unwrap_err();
        assert!(err_cap.to_string().contains("learnings"));

        // LearningUpdateStatus using losing alias ID `lrn_z` with huge promoted list MUST fail on tombstone/row budget!
        let env_upd_z = OpEnvelope {
            op_id: "op_s204_u".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_300, 0, "rep_b"),
            replica_id: "rep_b".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::LearningUpdateStatus {
                id: "lrn_z".into(),
                status: "promoted".into(),
                promoted_memory_ids: vec!["M".repeat(20_000)],
            },
        };
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&env_upd_z)).unwrap();
        let err_upd = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_upd_z),
            16_000,
        )
        .unwrap_err();
        assert!(
            err_upd.to_string().contains("entity_tombstones")
                || err_upd.to_string().contains("learnings"),
            "unexpected err: {err_upd}"
        );

        // 2. RecallTraceUpsert with NULL `missing_target` + large `question` must NOT be NULL-poisoned!
        let env_trace = OpEnvelope {
            op_id: "op_s204_t".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_400, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::RecallTraceUpsert {
                trace_id: "trc_null_safe".into(),
                session_id: None,
                question: "Q".repeat(12_000),
                step: None,
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: "2026-01-15T00:00:02Z".into(),
            },
        };
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&env_trace)).unwrap();
        let err_trc = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_trace),
            8_000,
        )
        .unwrap_err();
        assert!(err_trc.to_string().contains("recall_traces"));

        // 3. ReflectionProposalResolve checks entity_tombstones even when no live proposal row exists!
        let env_prop_res = OpEnvelope {
            op_id: "op_s204_p".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_200_500, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::ReflectionProposalResolve {
                id: "prp_orphan_tomb".into(),
                status: "rejected".into(),
                timestamp: "2026-01-15T00:00:03Z".into(),
            },
        };
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(&env_prop_res)).unwrap();
        let err_prop = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_prop_res),
            64,
        )
        .unwrap_err();
        assert!(err_prop.to_string().contains("entity_tombstones"));
    }

    #[test]
    fn memory_set_item_edge_and_compressed_snapshot_budgets_enforce_limits() {
        let mut conn = Connection::open_in_memory().unwrap();
        configure_and_init(&conn).unwrap();
        let tx = conn.transaction().unwrap();

        let env_set = OpEnvelope {
            op_id: "op_b_set_1".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_201_100, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::MemorySetAdd {
                memory_id: "mem_b_1".into(),
                field: kernel_core::models::MemorySetField::Tags,
                value: "T".repeat(1_000),
            },
        };
        let env_edge = OpEnvelope {
            op_id: "op_b_edge_1".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(1_768_435_201_200, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::EdgeAdd {
                src_id: "mem_b_1".into(),
                kind: kernel_core::models::EdgeKind::Related,
                dst_id: "mem_b_".to_string() + &"D".repeat(1_000),
            },
        };
        apply_ops_batch_in_tx(&tx, &[env_set.clone(), env_edge.clone()]).unwrap();

        let err_set = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_set),
            512,
        )
        .unwrap_err();
        assert!(err_set.to_string().contains("memory_set_items"), "unexpected: {err_set}");

        let err_edge = validate_committed_rows_fit_snapshot_budget_limit(
            &tx,
            std::slice::from_ref(&env_edge),
            512,
        )
        .unwrap_err();
        assert!(err_edge.to_string().contains("memory_edges"), "unexpected: {err_edge}");

        // Compressed-bytes limit branch: raw fits max_raw, but incompressible bytes exceed max_compressed
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut noisy = String::with_capacity(6_000);
        for _ in 0..6_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            noisy.push((b'A' + (x % 26) as u8) as char);
        }
        let rec = SnapshotRecord::MemorySetItem(crate::snapshot::MemorySetItemSnapRow {
            memory_id: "mem_b_1".into(),
            field: "tags".into(),
            value: noisy,
            last_hlc: "0".into(),
            winner_op_id: "op_b_set_1".into(),
            deleted: 0,
        });
        let tight_compressed = SnapshotRecordBudget {
            max_raw: 64 * 1024,
            max_compressed: 512,
        };
        let err_comp = check_record_budget("memory_set_items", "mem_b_1", &rec, tight_compressed)
            .unwrap_err();
        assert!(
            err_comp.to_string().contains("compressed bytes"),
            "expected compressed budget failure, got: {err_comp}"
        );
    }
}
