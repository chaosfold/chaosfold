use super::mappers::*;
use super::{
    refs_bucket_for_workstream, ActivationCitationDaysBlockSnapRow, ClaimedFrontier,
    MemoryRetiredDotsBlockSnapRow, SnapshotChunkMeta, SnapshotManager, SnapshotManifest,
    SnapshotRecord, SnapshotWriteStats, SNAPSHOT_FORMAT_VERSION,
};
use crate::replica::{atomic_write_bytes, atomic_write_json};
use anyhow::{anyhow, Context, Result};
use kernel_core::hlc::Hlc;
use kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES;
use kernel_core::models::{new_ulid, now_utc_rfc3339};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

pub(crate) const RETIRED_DOTS_SNAPSHOT_BLOCK_SIZE: usize = 256;
pub(crate) const ACTIVATION_DAYS_SNAPSHOT_BLOCK_SIZE: usize = 256;

struct SnapshotJsonByteCounter(usize);

impl Write for SnapshotJsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Exact post-serialization JSONL byte length of a `SnapshotRecord` including trailing `\n`.
pub(crate) fn exact_snapshot_record_jsonl_bytes(rec: &SnapshotRecord) -> Result<usize> {
    let mut counter = SnapshotJsonByteCounter(0);
    serde_json::to_writer(&mut counter, rec)?;
    Ok(counter.0.saturating_add(1))
}

struct StreamingChunkWriter<'a> {
    store_dir: &'a Path,
    kind: &'static str,
    bucket: Option<u8>,
    chunk_limit: usize,
    max_compressed_bytes: usize,
    seq: u32,
    records: Vec<String>,
    buf_bytes: usize,
    out_meta: &'a mut Vec<SnapshotChunkMeta>,
    stats: SnapshotWriteStats,
}

impl<'a> StreamingChunkWriter<'a> {
    fn new(
        store_dir: &'a Path,
        kind: &'static str,
        bucket: Option<u8>,
        chunk_limit: usize,
        max_compressed_bytes: usize,
        out_meta: &'a mut Vec<SnapshotChunkMeta>,
    ) -> Self {
        Self {
            store_dir,
            kind,
            bucket,
            chunk_limit,
            max_compressed_bytes,
            seq: 0,
            records: Vec::new(),
            buf_bytes: 0,
            out_meta,
            stats: SnapshotWriteStats::default(),
        }
    }

    fn push(&mut self, rec: &SnapshotRecord) -> Result<()> {
        let line = serde_json::to_string(rec)?;
        let line_bytes = line.len().saturating_add(1);
        if line_bytes > MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES {
            return Err(anyhow!(
                "single snapshot record ({} bytes) exceeds hard snapshot chunk limit of {} bytes",
                line_bytes,
                MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES
            ));
        }
        if !self.records.is_empty() && self.buf_bytes.saturating_add(line_bytes) > self.chunk_limit
        {
            self.flush()?;
        }
        self.records.push(line);
        self.buf_bytes = self.buf_bytes.saturating_add(line_bytes);
        self.stats.peak_buffered_bytes = self.stats.peak_buffered_bytes.max(self.buf_bytes);
        self.stats.peak_buffered_records = self
            .stats
            .peak_buffered_records
            .max(self.records.len() as u64);
        Ok(())
    }

    fn flush_slice(&mut self, slice: &[String]) -> Result<()> {
        if slice.is_empty() {
            return Ok(());
        }
        let mut raw = String::new();
        for line in slice {
            raw.push_str(line);
            raw.push('\n');
        }
        let compressed = kernel_core::limits::zstd_encode_bounded(
            raw.as_bytes(),
            MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            3,
            "snapshot chunk",
        )
        .context("zstd compress snapshot chunk")?;
        if compressed.len() > self.max_compressed_bytes {
            if slice.len() == 1 {
                return Err(anyhow!(
                    "single snapshot record ({} compressed bytes) exceeds configured snapshot chunk limit of {} bytes",
                    compressed.len(),
                    self.max_compressed_bytes
                ));
            }
            let mid = slice.len() / 2;
            self.flush_slice(&slice[..mid])?;
            return self.flush_slice(&slice[mid..]);
        }
        emit_compressed_chunk(
            &ChunkEmitMeta {
                store_dir: self.store_dir,
                kind: self.kind,
                bucket: self.bucket,
                seq: self.seq,
                raw_bytes: raw.len() as u64,
                row_count: slice.len() as u64,
            },
            &compressed,
            self.out_meta,
        )?;
        self.seq += 1;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.records.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(&mut self.records);
        self.buf_bytes = 0;
        self.flush_slice(&batch)
    }

    fn finish(mut self) -> Result<SnapshotWriteStats> {
        self.flush()?;
        Ok(self.stats)
    }
}

fn merge_stats(acc: &mut SnapshotWriteStats, other: SnapshotWriteStats) {
    acc.peak_buffered_bytes = acc.peak_buffered_bytes.max(other.peak_buffered_bytes);
    acc.peak_buffered_records = acc.peak_buffered_records.max(other.peak_buffered_records);
}

fn stream_table<T>(
    conn: &Connection,
    table: &str,
    sql: &str,
    mapper: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    wrap: fn(T) -> SnapshotRecord,
    writer: &mut StreamingChunkWriter<'_>,
    counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut cnt = 0u64;
    for row in stmt.query_map([], mapper)? {
        let rec = wrap(row?);
        writer.push(&rec)?;
        cnt += 1;
    }
    counts.insert(table.into(), cnt);
    Ok(())
}

fn stream_core_memory_and_work_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "scope_redirects",
        "SELECT from_scope, to_scope, hlc_sort, source_op_id, updated_at
         FROM scope_redirects ORDER BY from_scope ASC",
        map_scope_redirect_snap_row,
        SnapshotRecord::ScopeRedirect,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "entity_tombstones",
        "SELECT entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status,
                pruned_through_hlc, payload_json, updated_at
         FROM entity_tombstones ORDER BY entity_kind ASC, entity_id ASC",
        map_entity_tombstone_snap_row,
        SnapshotRecord::EntityTombstone,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "workstreams",
        "SELECT id, scope_id, raw_scope_id, slug, title, status, goal, current_state,
                decisions_json, blockers_json, open_questions_json, next_steps_json,
                touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                revision, hlc_sort, created_at, updated_at, deleted, cautions_json, winner_op_id
         FROM workstreams ORDER BY id ASC",
        map_workstream_snap_row,
        SnapshotRecord::Workstream,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "workstream_id_aliases",
        "SELECT alias_id, canonical_id FROM workstream_id_aliases ORDER BY alias_id ASC",
        map_workstream_id_alias_snap_row,
        SnapshotRecord::WorkstreamIdAlias,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "todos",
        "SELECT id, scope_id, raw_scope_id, workstream_id, title, description, status, priority,
                due_at, source, blocker_reason, tags_json, attachments_json, revision, hlc_sort,
                winner_op_id, created_at, updated_at, deleted FROM todos ORDER BY id ASC",
        map_todo_snap_row,
        SnapshotRecord::Todo,
        writer,
        table_counts,
    )?;
    stream_memory_and_conflict_branch_records(conn, writer, table_counts)?;
    stream_memory_graph_records(conn, writer, table_counts)
}

fn stream_memory_and_conflict_branch_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, scope_id, raw_scope_id, key, name, title, layer, status, is_init,
                freshness_profile, description, body, pattern_key, component, kind, stage,
                actionability, recurrence_count, last_updated_at, last_confirmed_at,
                verification_status, provenance_json, body_base_op_id, conflict_branches_json,
                winner_dot, meta_hlc_sort, meta_op_id, revision, hlc_sort, deleted
         FROM memories ORDER BY id ASC",
    )?;
    let mut mem_cnt = 0u64;
    for row in stmt.query_map([], map_memory_snap_row)? {
        let mut mem = row?;
        mem.conflict_branches_json = "[]".to_string();
        writer.push(&SnapshotRecord::Memory(mem))?;
        mem_cnt += 1;
    }
    table_counts.insert("memories".into(), mem_cnt);
    stream_table(
        conn,
        "memory_content_versions",
        "SELECT memory_id, dot_op_id, replica_id, hlc_sort, updated_at, title, description, body
         FROM memory_content_versions ORDER BY memory_id ASC, hlc_sort ASC, dot_op_id ASC",
        map_memory_content_version_snap_row,
        SnapshotRecord::MemoryContentVersion,
        writer,
        table_counts,
    )?;
    stream_memory_retired_dots_blocks(conn, writer, table_counts)
}

fn stream_memory_retired_dots_blocks(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT memory_id, dot_op_id FROM memory_retired_dots
         ORDER BY memory_id ASC, dot_op_id ASC",
    )?;
    let mut cur_mem: Option<String> = None;
    let mut buf: Vec<String> = Vec::new();
    let mut total = 0u64;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (mem_id, dot) = row?;
        let flush = cur_mem.as_deref().is_some_and(|m| m != mem_id)
            || buf.len() >= RETIRED_DOTS_SNAPSHOT_BLOCK_SIZE;
        if flush {
            if let Some(m) = cur_mem.clone() {
                let dots = std::mem::take(&mut buf);
                writer.push(&SnapshotRecord::MemoryRetiredDotsBlock(
                    MemoryRetiredDotsBlockSnapRow { memory_id: m, dot_op_ids: dots },
                ))?;
            }
        }
        cur_mem = Some(mem_id);
        buf.push(dot);
        total += 1;
    }
    if let (Some(m), false) = (cur_mem, buf.is_empty()) {
        writer.push(&SnapshotRecord::MemoryRetiredDotsBlock(
            MemoryRetiredDotsBlockSnapRow { memory_id: m, dot_op_ids: buf },
        ))?;
    }
    table_counts.insert("memory_retired_dots".into(), total);
    Ok(())
}

fn stream_activation_citation_days_blocks(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT raw_target, day_utc FROM activation_citation_days
         ORDER BY raw_target ASC, day_utc ASC",
    )?;
    let mut cur_target: Option<String> = None;
    let mut buf: Vec<String> = Vec::new();
    let mut total = 0u64;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (target, day) = row?;
        let flush = cur_target.as_deref().is_some_and(|t| t != target)
            || buf.len() >= ACTIVATION_DAYS_SNAPSHOT_BLOCK_SIZE;
        if flush {
            if let Some(t) = cur_target.clone() {
                let days = std::mem::take(&mut buf);
                writer.push(&SnapshotRecord::ActivationCitationDaysBlock(
                    ActivationCitationDaysBlockSnapRow {
                        raw_target: t,
                        days_utc: days,
                    },
                ))?;
            }
        }
        cur_target = Some(target);
        buf.push(day);
        total += 1;
    }
    if let (Some(t), false) = (cur_target, buf.is_empty()) {
        writer.push(&SnapshotRecord::ActivationCitationDaysBlock(
            ActivationCitationDaysBlockSnapRow {
                raw_target: t,
                days_utc: buf,
            },
        ))?;
    }
    table_counts.insert("activation_citation_days".into(), total);
    Ok(())
}

fn stream_activation_fact_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_activation_citation_days_blocks(conn, writer, table_counts)?;
    stream_table(
        conn,
        "activation_pulses",
        "SELECT pulse_id, raw_target, ts_ms, fast_milli, slow_milli
         FROM activation_pulses ORDER BY pulse_id ASC",
        map_activation_pulse_snap_row,
        SnapshotRecord::ActivationPulse,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "activation_trace_targets",
        "SELECT trace_id, raw_target FROM activation_trace_targets
         ORDER BY trace_id ASC, raw_target ASC",
        map_activation_trace_target_snap_row,
        SnapshotRecord::ActivationTraceTarget,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "activation_trace_feedbacks",
        "SELECT op_id, trace_id, outcome, ts_ms FROM activation_trace_feedbacks
         ORDER BY op_id ASC",
        map_activation_trace_feedback_snap_row,
        SnapshotRecord::ActivationTraceFeedback,
        writer,
        table_counts,
    )?;
    Ok(())
}

fn stream_memory_graph_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "memory_id_aliases",
        "SELECT alias_id, canonical_id FROM memory_id_aliases ORDER BY alias_id ASC",
        map_memory_id_alias_snap_row,
        SnapshotRecord::MemoryIdAlias,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "memory_edges",
        "SELECT src_id, kind, dst_id, last_hlc, winner_op_id, deleted
         FROM memory_edges ORDER BY src_id ASC, kind ASC, dst_id ASC",
        map_memory_edge_snap_row,
        SnapshotRecord::MemoryEdge,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "memory_set_items",
        "SELECT memory_id, field, value, last_hlc, winner_op_id, deleted
         FROM memory_set_items ORDER BY memory_id ASC, field ASC, value ASC",
        map_memory_set_item_snap_row,
        SnapshotRecord::MemorySetItem,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "memory_activation_stats",
        "SELECT memory_key, citation_days, last_cited_day, cited_days_mask,
                fast_energy, slow_energy, ref_ts, last_touched_at
         FROM memory_activation_stats ORDER BY memory_key ASC",
        map_memory_activation_snap_row,
        SnapshotRecord::MemoryActivation,
        writer,
        table_counts,
    )?;
    stream_activation_fact_records(conn, writer, table_counts)
}

fn stream_knowledge_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "learnings",
        "SELECT id, scope_id, raw_scope_id, external_dl_id, timestamp, source_workstream_id,
                source_slug, source_sections, learning_type, pattern_key, summary,
                details, why_reusable, suggested_targets_json, related_files_json,
                see_also, status, promoted_memory_ids_json, hlc_sort FROM learnings ORDER BY id ASC",
        map_learning_snap_row,
        SnapshotRecord::Learning,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "learning_id_aliases",
        "SELECT alias_id, canonical_id FROM learning_id_aliases ORDER BY alias_id ASC",
        map_learning_id_alias_snap_row,
        SnapshotRecord::LearningIdAlias,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "timeline_events",
        "SELECT id, scope_id, raw_scope_id, timestamp, workstream_id, todo_id, kind, summary,
                details, files_json, commit_sha, metadata_json FROM timeline_events ORDER BY id ASC",
        map_timeline_event_snap_row,
        SnapshotRecord::TimelineEvent,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "assets",
        "SELECT id, scope_id, raw_scope_id, uri, title, description, kind, storage_mode, source_url,
                mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size,
                object_count, etag, schema_json, descriptor_json, current_version,
                tags_json, derived_from_json, provenance_json, verification_status,
                revision, version_rank, hlc_sort, winner_op_id, created_at, updated_at, deleted
         FROM assets ORDER BY id ASC",
        map_asset_snap_row,
        SnapshotRecord::Asset,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "asset_id_aliases",
        "SELECT alias_id, canonical_id FROM asset_id_aliases ORDER BY alias_id ASC",
        map_asset_id_alias_snap_row,
        SnapshotRecord::AssetIdAlias,
        writer,
        table_counts,
    )?;
    Ok(())
}

fn stream_recipe_and_eval_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "recipes",
        "SELECT id, scope_id, raw_scope_id, uri, title, description, tier, version, body,
                input_assets_json, output_asset, assertions_json, provenance_json,
                verification_status, revision, hlc_sort, winner_op_id, updated_at, deleted
         FROM recipes ORDER BY id ASC",
        map_recipe_snap_row,
        SnapshotRecord::Recipe,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "eval_cases",
        "SELECT id, scope_id, raw_scope_id, case_id, suite, case_type, status, description, question,
                active_answer_id, current_answer_json, answer_history_json,
                evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at
         FROM eval_cases ORDER BY id ASC",
        map_eval_case_snap_row,
        SnapshotRecord::EvalCase,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "eval_runs",
        "SELECT run_id, case_id, scope_id, raw_scope_id, verdict, trace_id, summary_json, ran_at
         FROM eval_runs ORDER BY run_id ASC",
        map_eval_run_snap_row,
        SnapshotRecord::EvalRun,
        writer,
        table_counts,
    )?;
    Ok(())
}

fn stream_reflect_and_transcript_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "recall_traces",
        "SELECT trace_id, session_id, question, steps_json, outcome, notes,
                missing_target, created_at, updated_at FROM recall_traces ORDER BY trace_id ASC",
        map_recall_trace_snap_row,
        SnapshotRecord::RecallTrace,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "reflection_proposals",
        "SELECT id, scope_id, raw_scope_id, kind, status, title, rationale, target_memory_key,
                payload_json, source_trace_ids_json, source_learning_ids_json,
                source_turn_refs_json, dream_run_id, created_at, resolved_at, hlc_sort
         FROM reflection_proposals ORDER BY id ASC",
        map_reflection_proposal_snap_row,
        SnapshotRecord::ReflectionProposal,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "transcript_sessions",
        "SELECT session_id, scope_id, raw_scope_id, host, cwd, repo_root, workstream_id,
                turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                first_ts, last_ts, purged FROM transcript_sessions ORDER BY session_id ASC",
        map_transcript_session_snap_row,
        SnapshotRecord::TranscriptSession,
        writer,
        table_counts,
    )?;
    stream_transcript_and_daily_records(conn, writer, table_counts)
}

fn stream_transcript_and_daily_records(
    conn: &Connection,
    writer: &mut StreamingChunkWriter<'_>,
    table_counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    stream_table(
        conn,
        "transcript_chunks",
        "SELECT chunk_id, session_id, blob_rel_path, blake3_hash,
                start_turn_index, end_turn_index, turn_count,
                user_turn_count, signal_count, raw_workstream_id,
                user_turn_bitmap, signal_turn_bitmap, created_at
         FROM transcript_chunks ORDER BY chunk_id ASC",
        map_transcript_chunk_snap_row,
        SnapshotRecord::TranscriptChunk,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "transcript_remote_objects",
        "SELECT destination_id, remote_key, session_id, chunk_id,
                blake3_hash, encrypted, deleted, state, key_fingerprint, updated_at
         FROM transcript_remote_objects ORDER BY destination_id ASC, remote_key ASC",
        map_transcript_remote_object_snap_row,
        SnapshotRecord::TranscriptRemoteObject,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "dream_runs",
        "SELECT run_id, scope_id, raw_scope_id, mode, status, executor, lease_expires_at,
                sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                started_at, completed_at FROM dream_runs ORDER BY run_id ASC",
        map_dream_run_snap_row,
        SnapshotRecord::DreamRun,
        writer,
        table_counts,
    )?;
    stream_table(
        conn,
        "daily_notes",
        "SELECT date, scope_id, raw_scope_id, headline, summary, user_notes,
                highlights_json, tags_json, revision, hlc_sort, updated_at
         FROM daily_notes ORDER BY date ASC",
        map_daily_note_snap_row,
        SnapshotRecord::DailyNote,
        writer,
        table_counts,
    )?;
    Ok(())
}

fn stream_workstream_ref_buckets(
    conn: &Connection,
    store_dir: &Path,
    chunk_limit: usize,
    max_compressed_bytes: usize,
    chunks: &mut Vec<SnapshotChunkMeta>,
    table_counts: &mut BTreeMap<String, u64>,
    stats: &mut SnapshotWriteStats,
) -> Result<()> {
    let ref_ws_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT workstream_id FROM workstream_refs ORDER BY workstream_id ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut by_bucket: BTreeMap<u8, Vec<&str>> = BTreeMap::new();
    for id in &ref_ws_ids {
        by_bucket
            .entry(refs_bucket_for_workstream(id))
            .or_default()
            .push(id.as_str());
    }
    let mut total_cnt = 0u64;
    if !by_bucket.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT id, workstream_id, name, description, kind, content_md,
                    metadata_json, hlc_sort, created_at, updated_at, winner_op_id
             FROM workstream_refs WHERE workstream_id = ?1 ORDER BY name ASC",
        )?;
        for (bucket, ids) in by_bucket {
            let mut writer = StreamingChunkWriter::new(
                store_dir,
                "refs",
                Some(bucket),
                chunk_limit,
                max_compressed_bytes,
                chunks,
            );
            for ws_id in ids {
                for row in stmt.query_map([ws_id], map_workstream_ref_snap_row)? {
                    writer.push(&SnapshotRecord::WorkstreamRef(row?))?;
                    total_cnt += 1;
                }
            }
            merge_stats(stats, writer.finish()?);
        }
    }
    table_counts.insert("workstream_refs".into(), total_cnt);
    Ok(())
}

pub(super) struct SnapshotFrontierSpec {
    pub(super) covered_frontier: BTreeMap<String, u64>,
    pub(super) covered_segment_names: std::collections::BTreeSet<String>,
    pub(super) max_hlc: Option<Hlc>,
}

pub(super) fn write_staged_local_snapshot_with_stats(
    conn: &Connection,
    store_dir: &Path,
    spec: SnapshotFrontierSpec,
    max_raw_chunk_bytes: usize,
    max_compressed_chunk_bytes: usize,
) -> Result<(SnapshotManifest, SnapshotWriteStats)> {
    if !spec.covered_frontier.is_empty() && spec.covered_segment_names.is_empty() {
        return Err(anyhow!(
            "refusing to write snapshot with non-empty covered_frontier without exact covered_segment_names"
        ));
    }
    fs::create_dir_all(SnapshotManager::manifests_dir(store_dir))?;
    fs::create_dir_all(SnapshotManager::chunks_dir(store_dir))?;

    let chunk_limit = max_raw_chunk_bytes.clamp(512, MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES);
    let comp_limit = max_compressed_chunk_bytes.max(64 * 1024);
    let mut table_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut chunks = Vec::new();
    let mut stats = SnapshotWriteStats::default();

    {
        let mut core_writer =
            StreamingChunkWriter::new(store_dir, "core", None, chunk_limit, comp_limit, &mut chunks);
        stream_core_memory_and_work_records(conn, &mut core_writer, &mut table_counts)?;
        stream_knowledge_records(conn, &mut core_writer, &mut table_counts)?;
        stream_recipe_and_eval_records(conn, &mut core_writer, &mut table_counts)?;
        stream_reflect_and_transcript_records(conn, &mut core_writer, &mut table_counts)?;
        merge_stats(&mut stats, core_writer.finish()?);
    }
    stream_workstream_ref_buckets(
        conn,
        store_dir,
        chunk_limit,
        comp_limit,
        &mut chunks,
        &mut table_counts,
        &mut stats,
    )?;

    let retention = SnapshotManager::compute_retention_summary(conn)?;
    let now = now_utc_rfc3339();
    let compact_ts: String = now.chars().filter(|c| c.is_ascii_digit()).take(14).collect();
    let snapshot_id = format!("snap-{}-{}", compact_ts, new_ulid().to_ascii_lowercase());
    let manifest = SnapshotManifest {
        snapshot_id: snapshot_id.clone(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: now,
        max_hlc: spec.max_hlc,
        covered_frontier: ClaimedFrontier::from_claimed_map(spec.covered_frontier),
        chunks,
        table_counts,
        covered_segment_names: spec.covered_segment_names,
        retention,
    };
    SnapshotManager::validate_manifest_contract(&manifest)?;
    atomic_write_json(&SnapshotManager::manifest_path(store_dir, &snapshot_id), &manifest)?;
    Ok((manifest, stats))
}

struct ChunkEmitMeta<'a> {
    store_dir: &'a Path,
    kind: &'a str,
    bucket: Option<u8>,
    seq: u32,
    raw_bytes: u64,
    row_count: u64,
}

fn emit_compressed_chunk(
    meta: &ChunkEmitMeta<'_>,
    compressed: &[u8],
    out_meta: &mut Vec<SnapshotChunkMeta>,
) -> Result<()> {
    let blake3_hash = blake3::hash(compressed).to_hex().to_string();
    let target = SnapshotManager::chunk_path(meta.store_dir, &blake3_hash);
    if !SnapshotManager::has_valid_local_chunk(meta.store_dir, &blake3_hash) {
        atomic_write_bytes(&target, compressed)?;
    }
    out_meta.push(SnapshotChunkMeta {
        kind: meta.kind.to_string(),
        bucket: meta.bucket,
        seq: meta.seq,
        blake3_hash,
        raw_bytes: meta.raw_bytes,
        compressed_bytes: compressed.len() as u64,
        row_count: meta.row_count,
        remote_epoch: 0,
        origin_snapshot_id: String::new(),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::row_types::TimelineEventSnapRow;
    use tempfile::tempdir;

    #[test]
    fn streaming_chunk_writer_rejects_single_record_exceeding_hard_limit() {
        let dir = tempdir().unwrap();
        let mut out_meta = Vec::new();
        let mut writer = StreamingChunkWriter::new(
            dir.path(),
            "timeline",
            None,
            MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            kernel_core::limits::MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES,
            &mut out_meta,
        );
        let oversized = SnapshotRecord::TimelineEvent(TimelineEventSnapRow {
            id: "tml_oversized".into(),
            scope_id: "personal".into(),
            raw_scope_id: String::new(),
            timestamp: "2026-01-15T00:00:00Z".into(),
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: "too big".into(),
            details: "a".repeat(MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES + 1),
            files_json: "[]".into(),
            commit_sha: String::new(),
            metadata_json: "{}".into(),
        });
        let err = writer.push(&oversized).unwrap_err();
        assert!(err.to_string().contains("exceeds hard snapshot chunk limit"));
        // Flush on empty writer is a clean no-op
        writer.flush().unwrap();
        assert!(out_meta.is_empty());
    }
}
