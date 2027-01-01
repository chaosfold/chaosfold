use super::apply_records;
use super::{SnapshotManager, SnapshotManifest, SnapshotRecord};
use crate::apply::{
    reindex_learning_fts, reindex_transcript_turn_fts_mode, reindex_workstream_fts,
    reindex_workstream_ref_fts,
};
use crate::fts_index::reindex_memories_fts_batch;
use anyhow::{anyhow, Context, Result};
use rusqlite::{OptionalExtension, Transaction};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Default)]
pub(super) struct RestoreAcc {
    pub(super) ws_id_remap: HashMap<String, String>,
    pub(super) ws_alias_pairs: Vec<(String, String)>,
    pub(super) mem_alias_pairs: Vec<(String, String)>,
    pub(super) asset_alias_pairs: Vec<(String, String)>,
    pub(super) learning_alias_pairs: Vec<(String, String)>,
    pub(super) observed_tombstone_nks: Vec<(String, String, String)>,
    pub(super) saw_scope_redirect: bool,
    pub(super) saw_tombstone: bool,
    pub(super) saw_mem_content_versions: bool,
    pub(super) saw_mem_retired_dots: bool,
    pub(super) saw_activation_facts: bool,
    pub(super) mem_mv_reproject_ids: Vec<String>,
    pub(super) ws_fts_ids: Vec<String>,
    pub(super) ref_fts_keys: Vec<(String, String)>,
    pub(super) mem_fts_ids: Vec<String>,
    pub(super) lrn_fts_ids: Vec<String>,
    pub(super) turn_fts_ids: HashSet<String>,
    pub(super) purged_sessions: HashSet<String>,
}

pub(super) fn query_session_purged(tx: &Transaction<'_>, session_id: &str) -> Result<bool> {
    let res = tx.query_row(
        "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, i64>(0),
    );
    Ok(res.optional()?.unwrap_or(0) != 0)
}

fn finalize_restored_snapshot_in_tx(
    tx: &Transaction<'_>,
    merge_lww: bool,
    mut acc: RestoreAcc,
) -> Result<()> {
    if merge_lww {
        crate::apply::converge_asset_alias_classes(tx, &acc.asset_alias_pairs)?;
        let (dirty_ws, dirty_refs) =
            crate::apply::converge_workstream_alias_classes(tx, &acc.ws_alias_pairs)?;
        acc.ws_fts_ids.extend(dirty_ws);
        acc.ref_fts_keys.extend(dirty_refs);
        let dirty_mem = crate::apply::converge_memory_alias_classes(tx, &acc.mem_alias_pairs)?;
        acc.mem_fts_ids.extend(dirty_mem);
        let dirty_lrn = crate::apply::converge_learning_alias_classes(tx, &acc.learning_alias_pairs)?;
        acc.lrn_fts_ids.extend(dirty_lrn);
    }
    super::conflict_branches::reconcile_staged_memory_mv_state_in_tx(tx, &mut acc)?;
    if acc.saw_activation_facts || (merge_lww && crate::activation::activation_facts_exist_in_tx(tx)?)
    {
        crate::activation::reproject_all_activation_stats_in_tx(tx)?;
    }
    crate::apply::reconcile_transcript_session_counts(tx)?;
    if merge_lww || acc.saw_tombstone {
        crate::apply::enrich_empty_tombstone_natural_keys(tx)?;
        let (nk_ws, nk_refs, nk_lrns) =
            crate::apply::converge_natural_key_tombstones_after_merge(
                tx,
                &acc.observed_tombstone_nks,
            )?;
        acc.ws_fts_ids.extend(nk_ws);
        acc.ref_fts_keys.extend(nk_refs);
        acc.lrn_fts_ids.extend(nk_lrns);
        crate::apply::enforce_tombstones_after_merge(tx)?;
    }
    // R13-P1-09: Reconcile hydrated transcript turns & sessions against workstream aliases on
    // BOTH cold restore and snapshot merge (since chunks may restore before alias records).
    crate::apply::reconcile_transcript_workstream_aliases(tx)?;
    if merge_lww || acc.saw_scope_redirect {
        crate::apply::reconcile_all_table_scopes(tx)?;
    }
    for id in acc.ws_fts_ids {
        reindex_workstream_fts(tx, &id)?;
    }
    for (ws_id, name) in acc.ref_fts_keys {
        reindex_workstream_ref_fts(tx, &ws_id, &name)?;
    }
    reindex_memories_fts_batch(tx, &acc.mem_fts_ids, !merge_lww)?;
    for id in acc.lrn_fts_ids {
        reindex_learning_fts(tx, &id)?;
    }
    let skip_turn_delete = !merge_lww;
    for id in acc.turn_fts_ids {
        reindex_transcript_turn_fts_mode(tx, &id, skip_turn_delete)?;
    }
    Ok(())
}

fn validate_required_hlc_sort(label: &str, hlc_sort: &str) -> Result<()> {
    kernel_core::hlc::validate_hlc_sort_key(hlc_sort)
        .map_err(|e| anyhow!("invalid snapshot {} HLC '{}': {}", label, hlc_sort, e))
}

fn validate_snapshot_record_hlcs(rec: &SnapshotRecord) -> Result<()> {
    match rec {
        SnapshotRecord::Workstream(r) => validate_required_hlc_sort("workstream", &r.hlc_sort),
        SnapshotRecord::WorkstreamRef(r) => validate_required_hlc_sort("workstream_ref", &r.hlc_sort),
        SnapshotRecord::Todo(r) => validate_required_hlc_sort("todo", &r.hlc_sort),
        SnapshotRecord::Memory(r) => validate_required_hlc_sort("memory", &r.hlc_sort),
        SnapshotRecord::MemoryContentVersion(r) => {
            validate_required_hlc_sort("memory_content_version", &r.hlc_sort)
        }
        SnapshotRecord::MemoryRetiredDotsBlock(_) => Ok(()),
        SnapshotRecord::MemoryEdge(r) => validate_required_hlc_sort("memory_edge", &r.last_hlc),
        SnapshotRecord::MemorySetItem(r) => validate_required_hlc_sort("memory_set_item", &r.last_hlc),
        SnapshotRecord::Learning(r) => validate_required_hlc_sort("learning", &r.hlc_sort),
        SnapshotRecord::Asset(r) => validate_required_hlc_sort("asset", &r.hlc_sort),
        SnapshotRecord::ScopeRedirect(r) => validate_required_hlc_sort("scope_redirect", &r.hlc_sort),
        SnapshotRecord::EntityTombstone(r) => {
            validate_required_hlc_sort("entity_tombstone", &r.hlc_sort)?;
            if !r.pruned_through_hlc.is_empty() {
                validate_required_hlc_sort("entity_tombstone.pruned_through_hlc", &r.pruned_through_hlc)?;
            }
            Ok(())
        }
        SnapshotRecord::Recipe(r) => validate_required_hlc_sort("recipe", &r.hlc_sort),
        SnapshotRecord::EvalCase(r) => validate_required_hlc_sort("eval_case", &r.hlc_sort),
        SnapshotRecord::ReflectionProposal(r) => {
            validate_required_hlc_sort("reflection_proposal", &r.hlc_sort)
        }
        SnapshotRecord::DailyNote(r) => validate_required_hlc_sort("daily_note", &r.hlc_sort),
        SnapshotRecord::WorkstreamIdAlias(_)
        | SnapshotRecord::MemoryIdAlias(_)
        | SnapshotRecord::MemoryActivation(_)
        | SnapshotRecord::ActivationCitationDaysBlock(_)
        | SnapshotRecord::ActivationPulse(_)
        | SnapshotRecord::ActivationTraceTarget(_)
        | SnapshotRecord::ActivationTraceFeedback(_)
        | SnapshotRecord::LearningIdAlias(_)
        | SnapshotRecord::TimelineEvent(_)
        | SnapshotRecord::AssetIdAlias(_)
        | SnapshotRecord::EvalRun(_)
        | SnapshotRecord::RecallTrace(_)
        | SnapshotRecord::TranscriptSession(_)
        | SnapshotRecord::TranscriptChunk(_)
        | SnapshotRecord::TranscriptRemoteObject(_)
        | SnapshotRecord::DreamRun(_) => Ok(()),
    }
}

pub(super) fn restore_snapshot_chunks_in_tx(
    tx: &Transaction<'_>,
    store_dir: &Path,
    data_store_dir: Option<&Path>,
    manifest: &SnapshotManifest,
    merge_lww: bool,
    _forked_replica_branches: &BTreeSet<String>,
) -> Result<usize> {
    SnapshotManager::validate_manifest_contract(manifest)?;
    let mut ordered_chunks = manifest.chunks.clone();
    ordered_chunks.sort_by(|a, b| {
        let a_rank = u8::from(a.kind != "core");
        let b_rank = u8::from(b.kind != "core");
        (a_rank, a.bucket, a.seq).cmp(&(b_rank, b.bucket, b.seq))
    });

    let mut total_rows = 0usize;
    let mut acc = RestoreAcc::default();
    if merge_lww {
        // Capture pre-merge tombstone natural keys before streaming Asset/Entity records so an
        // eager natural-key fold during streaming never drops a secondary key needed to link an
        // incoming EntityTombstone later in the snapshot (`S1 ⊔ S2 == S2 ⊔ S1`).
        let mut stmt = tx.prepare(
            "SELECT entity_kind, entity_id, natural_key
             FROM entity_tombstones
             WHERE natural_key != ''",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        for row in rows {
            acc.observed_tombstone_nks.push(row?);
        }
    }

    for ch in &ordered_chunks {
        let c_path = SnapshotManager::chunk_path(store_dir, &ch.blake3_hash);
        let compressed = fs::read(&c_path).context("read snapshot chunk")?;
        let actual_hash = blake3::hash(&compressed).to_hex().to_string();
        if actual_hash != ch.blake3_hash {
            return Err(anyhow!(
                "corrupt snapshot chunk {:?}: expected {}, got {}",
                c_path,
                ch.blake3_hash,
                actual_hash
            ));
        }
        let raw = kernel_core::limits::zstd_decode_bounded(
            &compressed[..],
            kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            "snapshot chunk",
        )
        .context("decompress snapshot chunk")?;
        let text = String::from_utf8(raw)?;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let rec: SnapshotRecord = serde_json::from_str(line)?;
            validate_snapshot_record_hlcs(&rec)?;
            if apply_records::apply_snapshot_record(tx, rec, data_store_dir, merge_lww, &mut acc)? {
                total_rows += 1;
            }
        }
    }

    finalize_restored_snapshot_in_tx(tx, merge_lww, acc)?;
    Ok(total_rows)
}
