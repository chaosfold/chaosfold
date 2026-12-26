use super::apply_records::normalize_raw_scope;
use super::restore::{query_session_purged, RestoreAcc};
use super::{
    AssetSnapRow, DailyNoteSnapRow, DreamRunSnapRow, EntityTombstoneSnapRow, EvalCaseSnapRow,
    EvalRunSnapRow, LearningSnapRow, RecallTraceSnapRow, RecipeSnapRow, ReflectionProposalSnapRow,
    ScopeRedirectSnapRow, TimelineEventSnapRow, TranscriptChunkSnapRow,
    TranscriptRemoteObjectSnapRow, TranscriptSessionSnapRow,
};
use crate::apply::index_transcript_chunk_bytes;
use anyhow::{Context, Result};
use rusqlite::{params, Transaction};
use std::fs;
use std::path::Path;

pub(super) fn apply_learning_snap(
    tx: &Transaction<'_>,
    mut r: LearningSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if merge_lww {
        r.source_workstream_id =
            crate::apply::resolve_opt_workstream_id(tx, r.source_workstream_id.as_deref())?;
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    let changed = crate::apply::upsert_learning_canonical(
        tx,
        &crate::apply::LearningUpsertRow {
            id: &r.id,
            scope_id: &r.scope_id,
            raw_scope_id: &raw_scope,
            external_dl_id: r.external_dl_id.as_deref(),
            timestamp: &r.timestamp,
            source_workstream_id: r.source_workstream_id.as_deref(),
            source_slug: &r.source_slug,
            source_sections: &r.source_sections,
            learning_type: &r.learning_type,
            pattern_key: &r.pattern_key,
            summary: &r.summary,
            details: &r.details,
            why_reusable: &r.why_reusable,
            suggested_targets_json: &r.suggested_targets_json,
            related_files_json: &r.related_files_json,
            see_also: &r.see_also,
            status: &r.status,
            promoted_memory_ids_json: &r.promoted_memory_ids_json,
            hlc_sort: &r.hlc_sort,
            source_op_id: "",
        },
        merge_lww,
    )?;
    if let Some(canon_id) = changed {
        acc.lrn_fts_ids.push(canon_id);
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn apply_asset_snap(
    tx: &Transaction<'_>,
    r: AssetSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if r.deleted != 0 {
        anyhow::bail!(
            "unsupported soft-deleted asset snapshot row '{}': deletions must be encoded as entity_tombstones",
            r.id
        );
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    let mut incoming = crate::apply::OwnedAssetRow {
        id: r.id,
        scope_id: r.scope_id,
        raw_scope_id: raw_scope,
        uri: r.uri,
        title: r.title,
        description: r.description,
        kind: r.kind,
        storage_mode: r.storage_mode,
        source_url: r.source_url,
        mount_name: r.mount_name,
        remote_prefix: r.remote_prefix,
        local_blob_sha256: r.local_blob_sha256,
        mime_type: r.mime_type,
        byte_size: r.byte_size,
        object_count: r.object_count,
        etag: r.etag,
        schema_json: r.schema_json,
        descriptor_json: r.descriptor_json,
        current_version: r.current_version,
        tags_json: r.tags_json,
        derived_from_json: r.derived_from_json,
        provenance_json: r.provenance_json,
        verification_status: r.verification_status,
        revision: r.revision,
        version_rank: r.version_rank,
        hlc_sort: r.hlc_sort,
        winner_op_id: r.winner_op_id,
        created_at: r.created_at,
        updated_at: r.updated_at,
        deleted: r.deleted,
    };
    crate::apply::canonicalize_incoming_asset_row(&mut incoming)?;
    let outcome = crate::apply::upsert_asset_canonical(tx, "", &incoming, merge_lww)?;
    Ok(outcome.changed)
}

pub(super) fn apply_recipe_snap(tx: &Transaction<'_>, r: RecipeSnapRow, merge_lww: bool) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id);
    crate::apply::upsert_recipe_canonical(
        tx,
        &crate::apply::RecipeUpsertRow {
            id: &r.id,
            scope_id: &r.scope_id,
            raw_scope_id: raw_scope,
            uri: &r.uri,
            title: &r.title,
            description: &r.description,
            tier: &r.tier,
            version: r.version,
            body: &r.body,
            input_assets_json: &r.input_assets_json,
            output_asset: &r.output_asset,
            assertions_json: &r.assertions_json,
            provenance_json: &r.provenance_json,
            verification_status: &r.verification_status,
            hlc_sort: &r.hlc_sort,
            winner_op_id: &r.winner_op_id,
            updated_at: &r.updated_at,
            deleted: r.deleted,
        },
        merge_lww,
    )
}

pub(super) fn apply_eval_case_snap(tx: &Transaction<'_>, r: EvalCaseSnapRow, merge_lww: bool) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id);
    crate::apply::upsert_eval_case_canonical(
        tx,
        &crate::apply::EvalCaseUpsertRow {
            id: &r.id,
            scope_id: &r.scope_id,
            raw_scope_id: raw_scope,
            case_id: &r.case_id,
            suite: &r.suite,
            case_type: &r.case_type,
            status: &r.status,
            description: &r.description,
            question: &r.question,
            active_answer_id: &r.active_answer_id,
            current_answer_json: &r.current_answer_json,
            answer_history_json: &r.answer_history_json,
            evidence_json: &r.evidence_json,
            diagnostics_json: &r.diagnostics_json,
            tags_json: &r.tags_json,
            hlc_sort: &r.hlc_sort,
            updated_at: &r.updated_at,
        },
        merge_lww,
    )
}

pub(super) fn apply_recall_trace_snap(
    tx: &Transaction<'_>,
    r: RecallTraceSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if crate::apply::load_tombstone(tx, crate::apply::KIND_RECALL_TRACE, &r.trace_id)?
        .is_some_and(|t| !t.pruned_through_hlc.is_empty())
    {
        return Ok(false);
    }
    let steps = serde_json::from_str::<Vec<serde_json::Value>>(&r.steps_json).unwrap_or_default();
    if merge_lww {
        let res = crate::apply::upsert_recall_trace_canonical(
            tx,
            crate::apply::RecallTraceUpsertRow {
                trace_id: &r.trace_id,
                session_id: r.session_id.as_deref(),
                question: &r.question,
                steps,
                outcome: &r.outcome,
                notes: &r.notes,
                missing_target: &r.missing_target,
                created_at: &r.created_at,
                updated_at: &r.updated_at,
            },
        )?;
        return Ok(!res.suppressed_by_retention);
    }
    tx.execute(
        "INSERT OR REPLACE INTO recall_traces(
            trace_id, session_id, question, steps_json, outcome, notes,
            missing_target, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            r.trace_id, r.session_id, r.question, r.steps_json, r.outcome,
            r.notes, r.missing_target, r.created_at, r.updated_at,
        ],
    )?;
    Ok(true)
}

pub(super) fn apply_proposal_snap(
    tx: &Transaction<'_>,
    r: ReflectionProposalSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id);
    crate::apply::upsert_reflection_proposal_canonical(
        tx,
        &crate::apply::ReflectionProposalUpsertRow {
            id: &r.id,
            scope_id: &r.scope_id,
            raw_scope_id: raw_scope,
            kind: &r.kind,
            status: &r.status,
            title: &r.title,
            rationale: &r.rationale,
            target_memory_key: &r.target_memory_key,
            payload_json: &r.payload_json,
            source_trace_ids_json: &r.source_trace_ids_json,
            source_learning_ids_json: &r.source_learning_ids_json,
            source_turn_refs_json: &r.source_turn_refs_json,
            dream_run_id: r.dream_run_id.as_deref(),
            created_at: &r.created_at,
            resolved_at: r.resolved_at.as_deref(),
            hlc_sort: &r.hlc_sort,
            source_op_id: "",
        },
        merge_lww,
    )
}

pub(super) fn apply_transcript_session_snap(
    tx: &Transaction<'_>,
    mut r: TranscriptSessionSnapRow,
    merge_lww: bool,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    let existing_purged = query_session_purged(tx, &r.session_id)?;
    if r.purged != 0 || existing_purged {
        tx.execute(
            "INSERT INTO transcript_sessions(
                session_id, scope_id, raw_scope_id, host, cwd, repo_root, workstream_id,
                turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                first_ts, last_ts, purged
             ) VALUES (?1, 'personal', 'personal', '', '', '', NULL, 0, 0, 0, -1, '', '', 1)
             ON CONFLICT(session_id) DO UPDATE SET
                scope_id = 'personal', raw_scope_id = 'personal',
                host = '', cwd = '', repo_root = '', workstream_id = NULL,
                turn_count = 0, user_turn_count = 0, signal_count = 0,
                dreamed_up_to_turn = -1, first_ts = '', last_ts = '', purged = 1",
            params![r.session_id],
        )?;
        acc.purged_sessions.insert(r.session_id.clone());
        tx.execute("DELETE FROM transcript_turns_fts WHERE session_id = ?1", [&r.session_id])?;
        tx.execute("DELETE FROM transcript_turns WHERE session_id = ?1", [&r.session_id])?;
        tx.execute("DELETE FROM transcript_chunks WHERE session_id = ?1", [&r.session_id])?;
        return Ok(true);
    }
    if merge_lww {
        r.workstream_id = crate::apply::resolve_opt_workstream_id(tx, r.workstream_id.as_deref())?;
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    crate::apply::upsert_transcript_session_row(
        tx,
        &crate::apply::TranscriptSessionRowUpsert {
            session_id: &r.session_id,
            scope_id: &r.scope_id,
            raw_scope_id: &raw_scope,
            host: &r.host,
            cwd: &r.cwd,
            repo_root: &r.repo_root,
            workstream_id: r.workstream_id.as_deref(),
            turn_count: r.turn_count,
            user_turn_count: r.user_turn_count,
            signal_count: r.signal_count,
            dreamed_up_to_turn: r.dreamed_up_to_turn,
            first_ts: &r.first_ts,
            last_ts: &r.last_ts,
            additive_counts: false,
        },
    )?;
    Ok(true)
}

pub(super) fn apply_transcript_chunk_snap(
    tx: &Transaction<'_>,
    r: TranscriptChunkSnapRow,
    data_store_dir: Option<&Path>,
    acc: &mut RestoreAcc,
) -> Result<bool> {
    if acc.purged_sessions.contains(&r.session_id) || query_session_purged(tx, &r.session_id)? {
        return Ok(false);
    }
    let mut indexed_local = 0i64;
    if let Some(blob_path) = data_store_dir
        .and_then(|root| crate::apply::safe_transcript_blob_path(root, &r.blob_rel_path))
        .filter(|p| p.is_file())
    {
        let compressed = fs::read(&blob_path).context("read transcript chunk")?;
        for tid in index_transcript_chunk_bytes(tx, &compressed, &r.blake3_hash)? {
            acc.turn_fts_ids.insert(tid);
        }
        indexed_local = 1;
    }
    let _winning_path = crate::apply::upsert_transcript_chunk_canonical(
        tx,
        data_store_dir,
        &crate::apply::TranscriptChunkUpsertRow {
            chunk_id: &r.chunk_id,
            session_id: &r.session_id,
            blob_rel_path: &r.blob_rel_path,
            blake3_hash: &r.blake3_hash,
            start_turn_index: r.start_turn_index,
            end_turn_index: r.end_turn_index,
            turn_count: r.turn_count,
            user_turn_count: r.user_turn_count,
            signal_count: r.signal_count,
            raw_workstream_id: r
                .raw_workstream_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            user_turn_bitmap: &r.user_turn_bitmap,
            signal_turn_bitmap: &r.signal_turn_bitmap,
            indexed_local,
            created_at: &r.created_at,
        },
    )?;
    Ok(true)
}

pub(super) fn apply_dream_run_snap(tx: &Transaction<'_>, r: DreamRunSnapRow, merge_lww: bool) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    if merge_lww {
        if let Some(cur) = crate::apply::load_dream_run_order_key(tx, &r.run_id)? {
            let inc_key = crate::apply::DreamRunOrderKey {
                status: &r.status,
                ts: r.completed_at.as_deref().unwrap_or(r.started_at.as_str()),
                lease_expires_at: &r.lease_expires_at,
                turns_scanned: r.turns_scanned,
                proposals_created: r.proposals_created,
                notes: &r.notes,
                session_watermarks_json: &r.session_watermarks_json,
                sessions_covered_json: &r.sessions_covered_json,
                raw_scope_id: &raw_scope,
                mode: &r.mode,
                executor: &r.executor,
                started_at: &r.started_at,
                completed_at: r.completed_at.as_deref().unwrap_or(""),
            };
            if crate::apply::dream_run_cur_dominates(&cur.as_ref(), &inc_key) {
                return Ok(false);
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO dream_runs(
            run_id, scope_id, raw_scope_id, mode, status, executor, lease_expires_at,
            sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
            started_at, completed_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            r.run_id, r.scope_id, raw_scope, r.mode, r.status, r.executor, r.lease_expires_at,
            r.sessions_covered_json, r.session_watermarks_json, r.turns_scanned,
            r.proposals_created, r.notes, r.started_at, r.completed_at,
        ],
    )?;
    if merge_lww && r.status == "completed" {
        if let Ok(wms) =
            serde_json::from_str::<std::collections::BTreeMap<String, i64>>(&r.session_watermarks_json)
        {
            for (sid, max_turn) in wms {
                crate::apply::upsert_transcript_session_watermark(
                    tx,
                    &sid,
                    &r.scope_id,
                    &raw_scope,
                    max_turn,
                )?;
            }
        }
    }
    Ok(true)
}

pub(super) fn apply_daily_note_snap(tx: &Transaction<'_>, r: DailyNoteSnapRow, merge_lww: bool) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id);
    crate::apply::upsert_daily_note_canonical(
        tx,
        &crate::apply::DailyNoteUpsertRow {
            date: &r.date,
            scope_id: &r.scope_id,
            raw_scope_id: raw_scope,
            headline: &r.headline,
            summary: &r.summary,
            user_notes: &r.user_notes,
            highlights_json: &r.highlights_json,
            tags_json: &r.tags_json,
            revision: &r.revision,
            hlc_sort: &r.hlc_sort,
            updated_at: &r.updated_at,
        },
        merge_lww,
    )
}

pub(super) fn apply_scope_redirect_snap(tx: &Transaction<'_>, r: ScopeRedirectSnapRow) -> Result<bool> {
    tx.execute(
        "INSERT INTO scope_redirects(from_scope, to_scope, hlc_sort, source_op_id, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(from_scope) DO UPDATE SET
            to_scope = excluded.to_scope, hlc_sort = excluded.hlc_sort,
            source_op_id = excluded.source_op_id, updated_at = excluded.updated_at
         WHERE (scope_redirects.hlc_sort, scope_redirects.source_op_id)
            <= (excluded.hlc_sort, excluded.source_op_id)",
        params![r.from_scope, r.to_scope, r.hlc_sort, r.source_op_id, r.updated_at],
    )?;
    Ok(true)
}

pub(super) fn apply_entity_tombstone_snap(tx: &Transaction<'_>, r: EntityTombstoneSnapRow) -> Result<bool> {
    let _ = crate::apply::upsert_tombstone(
        tx,
        &crate::apply::TombstoneUpsert {
            entity_kind: &r.entity_kind,
            entity_id: &r.entity_id,
            natural_key: &r.natural_key,
            hlc_sort: &r.hlc_sort,
            source_op_id: &r.source_op_id,
            terminal_status: &r.terminal_status,
            pruned_through_hlc: &r.pruned_through_hlc,
            payload_json: &r.payload_json,
            updated_at: &r.updated_at,
        },
    )?;
    Ok(true)
}

pub(super) fn apply_transcript_remote_object_snap(
    tx: &Transaction<'_>,
    r: TranscriptRemoteObjectSnapRow,
) -> Result<bool> {
    crate::apply::upsert_transcript_remote_object_in_tx(
        tx,
        &crate::apply::TranscriptRemoteObjectUpsert {
            destination_id: &r.destination_id,
            remote_key: &r.remote_key,
            session_id: &r.session_id,
            chunk_id: &r.chunk_id,
            blake3_hash: &r.blake3_hash,
            encrypted: r.encrypted,
            state: &r.state,
            key_fingerprint: &r.key_fingerprint,
            updated_at: &r.updated_at,
        },
    )?;
    Ok(true)
}

pub(super) fn apply_alias_pair_snap(
    tx: &Transaction<'_>,
    table: &str,
    alias_id: String,
    canonical_id: String,
    merge_lww: bool,
    pairs: &mut Vec<(String, String)>,
) -> Result<bool> {
    if merge_lww {
        pairs.push((alias_id, canonical_id));
        return Ok(true);
    }
    tx.execute(
        &format!("INSERT OR IGNORE INTO {table}(alias_id, canonical_id) VALUES (?1, ?2)"),
        params![alias_id, canonical_id],
    )?;
    Ok(true)
}

pub(super) fn apply_timeline_event_snap(
    tx: &Transaction<'_>,
    mut r: TimelineEventSnapRow,
    merge_lww: bool,
) -> Result<bool> {
    if merge_lww {
        r.workstream_id =
            crate::apply::resolve_opt_workstream_id(tx, r.workstream_id.as_deref())?;
    }
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    tx.execute(
        "INSERT OR IGNORE INTO timeline_events(
            id, scope_id, raw_scope_id, timestamp, workstream_id, todo_id, kind, summary,
            details, files_json, commit_sha, metadata_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            r.id, r.scope_id, raw_scope, r.timestamp, r.workstream_id, r.todo_id, r.kind,
            r.summary, r.details, r.files_json, r.commit_sha, r.metadata_json,
        ],
    )?;
    Ok(true)
}

pub(super) fn apply_eval_run_snap(
    tx: &Transaction<'_>,
    r: EvalRunSnapRow,
) -> Result<bool> {
    let raw_scope = normalize_raw_scope(&r.raw_scope_id, &r.scope_id).to_string();
    tx.execute(
        "INSERT OR IGNORE INTO eval_runs(
            run_id, case_id, scope_id, raw_scope_id, verdict, trace_id, summary_json, ran_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            r.run_id, r.case_id, r.scope_id, raw_scope, r.verdict, r.trace_id,
            r.summary_json, r.ran_at
        ],
    )?;
    Ok(true)
}
