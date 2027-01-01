mod alias_uf;
mod asset;
mod asset_row;
mod daily_note;
pub(crate) mod eval_merge;
mod eval_reflect;
mod fts;
mod knowledge;
mod memory;
mod memory_mv;
mod merge;
mod scope;
mod todo;
mod tombstone;
mod transcript;
mod transcript_remote;
mod workstream;

pub use asset::AssetMutationOutcome;
pub use crate::dataset::{
    conflict_branch_ack_token, extract_asset_conflict_branches, extract_head_publication_id,
    extract_head_publication_id_for_asset, next_version_label_from_asset,
    resolve_requested_conflict_ack_tokens,
};
pub use knowledge::{LearningMutationOutcome, RecipeMutationOutcome};
pub use todo::TodoDeleteOutcome;
pub use workstream::WorkstreamRefMutationOutcome;
pub use fts::{
    reindex_learning_fts, reindex_memory_fts, reindex_transcript_turn_fts,
    reindex_transcript_turn_fts_mode, reindex_workstream_fts, reindex_workstream_ref_fts,
};
pub(crate) use alias_uf::{
    converge_asset_alias_classes, converge_learning_alias_classes, converge_memory_alias_classes,
    converge_natural_key_tombstones_after_merge, converge_workstream_alias_classes,
    normalize_machine_local_tables_in_conn,
};
pub(crate) use asset::{
    merge_or_rekey_asset_row_in_tx, recompute_asset_revisions_for_filter,
    resolve_asset_canonical_id, resolve_asset_canonical_id_conn, upsert_asset_canonical,
};
pub(crate) use asset_row::{
    canonicalize_incoming_asset_row, enforce_asset_tombstone_in_tx, filter_asset_row_by_tombstone,
    load_owned_asset_by, merge_asset_rows_canonical, OwnedAssetRow, SELECT_OWNED_ASSET_BY_ID,
};
pub(crate) use eval_merge::{
    upsert_eval_case_canonical, upsert_recall_trace_canonical, EvalCaseUpsertRow,
    RecallTraceUpsertRow,
};
pub use eval_merge::MAX_RECALL_TRACE_STEPS;
pub(crate) use eval_reflect::{
    dream_run_cur_dominates, load_dream_run_order_key, upsert_reflection_proposal_canonical,
    DreamRunOrderKey, ReflectionProposalUpsertRow,
};
pub(crate) use daily_note::{
    recompute_daily_note_revisions_for_filter, upsert_daily_note_canonical, DailyNoteUpsertRow,
};
pub(crate) use knowledge::{
    recompute_recipe_revisions_for_filter, resolve_learning_canonical_id,
    upsert_learning_canonical, upsert_recipe_canonical, LearningUpsertRow, RecipeUpsertRow,
};
pub(crate) use memory::{
    converge_memory_id, recompute_memory_revisions_for_filter, resolve_memory_canonical_id,
};
pub(crate) use memory_mv::{
    insert_head_if_unretired_in_tx, project_memory_from_mv_state_in_tx, retire_dots_in_tx,
    MemoryHeadVersion,
};
pub use merge::{encode_causal_base_op_id, encode_metadata_base_op_id};
pub(crate) use scope::{
    apply_scope_merged, compute_todo_revision, load_resolved_scope_map,
    recompute_todo_revisions_for_filter, reconcile_all_table_scopes, resolve_scope_in_tx,
    TodoRevisionFields,
};
pub(crate) use tombstone::{
    attach_tombstone_natural_key, enforce_single_tombstone,
    enforce_tombstones_after_merge, enrich_empty_tombstone_natural_keys, load_pruned_retention_map,
    load_tombstone, load_tombstones_by_natural_key, mark_tombstone_pruned, migrate_tombstone_alias,
    sweep_deleted_workstream_rows, upsert_tombstone, EntityTombstone, TombstoneUpsert, KIND_ASSET,
    KIND_LEARNING, KIND_RECALL_TRACE, KIND_REFLECTION_PROPOSAL, KIND_TODO, KIND_WORKSTREAM,
    PERMANENT_PRUNE_HLC,
};
pub use transcript_remote::{
    transcript_remote_object_state_rank, RemoteObjectState, TX_OBJ_STATE_DELETE_CONFIRMED,
    TX_OBJ_STATE_DELETE_RECHECK, TX_OBJ_STATE_INTENT, TX_OBJ_STATE_RETIRING,
    TX_OBJ_STATE_UPLOADED,
};
pub(crate) use transcript_remote::{
    upsert_transcript_remote_object_in_tx, TranscriptRemoteObjectUpsert,
};
pub(crate) use transcript::{
    collect_purged_session_blobs_for_swap, index_transcript_chunk_bytes,
    reconcile_transcript_session_counts, reconcile_transcript_workstream_aliases,
    upsert_transcript_chunk_canonical, upsert_transcript_session_row,
    upsert_transcript_session_watermark, TranscriptChunkUpsertRow, TranscriptSessionRowUpsert,
};
pub(crate) use workstream::{
    compute_workstream_rev, converge_workstream_id, load_workstream_lww_order,
    recompute_workstream_revisions_for_filter, resolve_opt_workstream_id,
    resolve_workstream_canonical_id, workstream_lww_cmp, workstream_ref_lww_cmp, WorkstreamLwwRef,
    WorkstreamRefLwwFields, WorkstreamRevisionFields,
};

use anyhow::{anyhow, Result};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{OpEnvelope, OpPayload};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default)]
pub struct PurgeFilePlan {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
    pub touched_activation_keys: BTreeSet<String>,
    pub asset_outcomes: Vec<AssetMutationOutcome>,
    pub recipe_outcomes: Vec<RecipeMutationOutcome>,
    pub todo_delete_outcomes: Vec<TodoDeleteOutcome>,
    pub workstream_ref_outcomes: Vec<WorkstreamRefMutationOutcome>,
    pub learning_outcomes: Vec<LearningMutationOutcome>,
    pub scope_redirects_changed: bool,
    pub transcript_remote_objects_changed: bool,
    pub ops_decoded: usize,
    pub ops_newly_applied: usize,
    pub ops_duplicate: usize,
}

impl PurgeFilePlan {
    pub fn extend(&mut self, other: PurgeFilePlan) {
        self.files.extend(other.files);
        self.dirs.extend(other.dirs);
        self.touched_activation_keys
            .extend(other.touched_activation_keys);
        self.asset_outcomes.extend(other.asset_outcomes);
        self.recipe_outcomes.extend(other.recipe_outcomes);
        self.todo_delete_outcomes.extend(other.todo_delete_outcomes);
        self.workstream_ref_outcomes
            .extend(other.workstream_ref_outcomes);
        self.learning_outcomes.extend(other.learning_outcomes);
        self.scope_redirects_changed |= other.scope_redirects_changed;
        self.transcript_remote_objects_changed |= other.transcript_remote_objects_changed;
        self.ops_decoded += other.ops_decoded;
        self.ops_newly_applied += other.ops_newly_applied;
        self.ops_duplicate += other.ops_duplicate;
    }

    pub fn execute(self) {
        for path in self.files {
            if !kernel_core::atomic_fs::is_real_file(&path) {
                continue;
            }
            if let Err(err) = std::fs::remove_file(&path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "failed to remove purged transcript blob"
                    );
                }
            }
        }
        for dir in self.dirs {
            if kernel_core::atomic_fs::is_real_dir(&dir) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct DirtyFts {
    pub(super) memories: HashSet<String>,
    pub(super) fresh_memories: HashSet<String>,
    pub(super) workstreams: HashSet<String>,
    pub(super) workstream_refs: HashSet<(String, String)>,
    pub(super) learnings: HashSet<String>,
    pub(super) transcript_turns: HashSet<String>,
    pub(super) purge_plan: PurgeFilePlan,
}

pub(super) fn map_string_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

pub(super) fn map_i64_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    r.get(0)
}

fn envelope_payload_digest(env: &OpEnvelope) -> Result<String> {
    let bytes = serde_json::to_vec(env)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Record `env.op_id` in `applied_ops` and verify fail-closed payload-digest immutability.
/// Returns `Ok(true)` if the op is new and must be applied, or `Ok(false)` if already applied.
fn record_applied_op_and_check_digest(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    dirty: &mut DirtyFts,
) -> Result<bool> {
    let incoming_digest = envelope_payload_digest(env)?;
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO applied_ops(op_id, hlc_ms, hlc_log, replica_id, applied_at, payload_digest)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            env.op_id,
            env.hlc.physical_ms,
            env.hlc.logical as i64,
            env.replica_id,
            now_utc_rfc3339(),
            incoming_digest,
        ],
    )?;
    dirty.purge_plan.ops_decoded += 1;
    if inserted == 0 {
        let existing_digest: String = tx
            .query_row(
                "SELECT payload_digest FROM applied_ops WHERE op_id = ?1",
                [&env.op_id],
                map_string_col0,
            )
            .optional()?
            .unwrap_or_default();
        if !existing_digest.is_empty() && existing_digest != incoming_digest {
            return Err(anyhow!(
                "conflicting OpEnvelope payload for immutable op_id '{}'",
                env.op_id
            ));
        }
        dirty.purge_plan.ops_duplicate += 1;
        return Ok(false);
    }
    dirty.purge_plan.ops_newly_applied += 1;
    Ok(true)
}

/// Deterministically apply a single OpEnvelope inside an active SQLite transaction.
fn apply_op_in_tx(
    tx: &Transaction<'_>,
    env: &OpEnvelope,
    store_dir: Option<&Path>,
    dirty: &mut DirtyFts,
) -> Result<()> {
    crate::oplog::validate_op_envelope(env)?;
    if !record_applied_op_and_check_digest(tx, env, dirty)? {
        return Ok(());
    }
    let hlc_sort = env.hlc.sort_key();

    match &env.payload {
        OpPayload::WorkstreamUpsert { .. }
        | OpPayload::WorkstreamAddRef { .. }
        | OpPayload::WorkstreamDelete { .. } => {
            workstream::apply_workstream_op(tx, env, &hlc_sort, dirty)
        }
        OpPayload::TodoUpsert { .. } | OpPayload::TodoDelete { .. } => {
            todo::apply_todo_op(tx, env, &hlc_sort, dirty)
        }
        OpPayload::MemoryUpsert { .. }
        | OpPayload::MemorySetAdd { .. }
        | OpPayload::MemorySetRemove { .. }
        | OpPayload::EdgeAdd { .. }
        | OpPayload::EdgeRemove { .. } => memory::apply_memory_op(tx, env, &hlc_sort, dirty),
        OpPayload::LearningCapture { .. }
        | OpPayload::LearningUpdateStatus { .. }
        | OpPayload::TimelineAppend { .. }
        | OpPayload::AssetUpsert { .. }
        | OpPayload::AssetDelete { .. }
        | OpPayload::RecipeUpsert { .. }
        | OpPayload::ScopeMerged { .. }
        | OpPayload::DailyNoteUpsert { .. } => {
            knowledge::apply_knowledge_op(tx, env, &hlc_sort, dirty)
        }
        OpPayload::EvalCaseUpsert { .. }
        | OpPayload::EvalRunAppend { .. }
        | OpPayload::RecallTraceUpsert { .. }
        | OpPayload::ReflectionProposalUpsert { .. }
        | OpPayload::ReflectionProposalResolve { .. }
        | OpPayload::DreamRunUpsert { .. } => {
            eval_reflect::apply_eval_or_reflect_op(tx, env, &hlc_sort, dirty)
        }
        OpPayload::TranscriptChunkRecorded { .. }
        | OpPayload::TranscriptSessionPurged { .. }
        | OpPayload::TranscriptRemoteObjectRecorded { .. }
        | OpPayload::TranscriptRemoteObjectDeleted { .. } => {
            transcript::apply_transcript_op(tx, env, store_dir, dirty)
        }
    }
}

/// Apply a batch of ops in a single transaction, deduplicating FTS reindexing across all indexed entity tables.
pub fn apply_ops_batch_in_tx(tx: &Transaction<'_>, ops: &[OpEnvelope]) -> Result<()> {
    let _ = apply_ops_batch_in_tx_with_store(tx, ops, None)?;
    Ok(())
}

pub fn apply_ops_batch_in_tx_with_store(
    tx: &Transaction<'_>,
    ops: &[OpEnvelope],
    store_dir: Option<&Path>,
) -> Result<PurgeFilePlan> {
    let mut dirty = DirtyFts::default();
    for env in ops {
        apply_op_in_tx(tx, env, store_dir, &mut dirty)?;
    }
    for mem_id in dirty.memories {
        let skip_delete = dirty.fresh_memories.contains(&mem_id);
        crate::fts_index::reindex_memory_fts_mode(tx, &mem_id, skip_delete)?;
    }
    for ws_id in dirty.workstreams {
        reindex_workstream_fts(tx, &ws_id)?;
    }
    for (ws_id, name) in dirty.workstream_refs {
        reindex_workstream_ref_fts(tx, &ws_id, &name)?;
    }
    for lrn_id in dirty.learnings {
        reindex_learning_fts(tx, &lrn_id)?;
    }
    if !dirty.transcript_turns.is_empty() {
        let fts_empty: bool = tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM transcript_turns_fts LIMIT 1)",
            [],
            |r| r.get(0),
        )?;
        for turn_id in dirty.transcript_turns {
            reindex_transcript_turn_fts_mode(tx, &turn_id, fts_empty)?;
        }
    }
    Ok(dirty.purge_plan)
}

pub(crate) fn cap_chars(s: &str, max_chars: usize) -> &str {
    if s.len() <= max_chars {
        return s;
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

pub fn safe_transcript_blob_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') {
        return None;
    }
    let p = Path::new(rel);
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg),
            _ => return None,
        }
    }
    if parts.len() < 3 || parts[0] != "blobs" || parts[1] != "transcripts" {
        return None;
    }
    Some(root.join(p))
}
