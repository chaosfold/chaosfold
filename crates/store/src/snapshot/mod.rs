mod apply_records;
mod apply_records_ext;
mod budget;
mod conflict_branches;
mod mappers;
mod restore;
mod row_types;
mod types;
mod write;

pub(crate) use budget::validate_committed_rows_fit_snapshot_budget;
pub use row_types::*;
pub use types::*;

use crate::replica::{atomic_write_bytes, atomic_write_json};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use kernel_core::hlc::Hlc;
use kernel_core::models::TodoAttachment;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const SNAPSHOT_FORMAT_VERSION: u32 = 4;
const _: () = assert!(SNAPSHOT_FORMAT_VERSION == crate::capabilities::CURRENT_SNAPSHOT_FORMAT_VERSION);
pub const REFS_BUCKET_COUNT: usize = 8;
pub use kernel_core::limits::MAX_RAW_SNAPSHOT_CHUNK_BYTES as MAX_RAW_CHUNK_BYTES;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LatestSnapshotPointer {
    pub snapshot_id: String,
}

pub(crate) fn sanitize_todo_attachments_json(raw: &str) -> String {
    let Ok(mut list) = serde_json::from_str::<Vec<TodoAttachment>>(raw) else {
        return "[]".to_string();
    };
    for att in &mut list {
        att.local_path.clear();
    }
    serde_json::to_string(&list).expect("serialize TodoAttachment list")
}

pub fn refs_bucket_for_workstream(ws_id: &str) -> u8 {
    let h = blake3::hash(ws_id.as_bytes());
    h.as_bytes()[0] % (REFS_BUCKET_COUNT as u8)
}

pub fn chunk_filename(blake3_hash: &str) -> String {
    format!("{}.chunk.zst", blake3_hash)
}

pub struct SnapshotManager;

impl SnapshotManager {
    pub fn snapshots_dir(store_dir: &Path) -> PathBuf {
        store_dir.join("snapshots")
    }

    pub fn manifests_dir(store_dir: &Path) -> PathBuf {
        Self::snapshots_dir(store_dir).join("manifests")
    }

    pub fn chunks_dir(store_dir: &Path) -> PathBuf {
        Self::snapshots_dir(store_dir).join("chunks")
    }

    pub fn latest_pointer_path(store_dir: &Path) -> PathBuf {
        Self::snapshots_dir(store_dir).join("latest.json")
    }

    pub fn manifest_path(store_dir: &Path, snapshot_id: &str) -> PathBuf {
        Self::manifests_dir(store_dir).join(format!("{}.json", snapshot_id))
    }

    pub fn chunk_path(store_dir: &Path, blake3_hash: &str) -> PathBuf {
        Self::chunks_dir(store_dir).join(chunk_filename(blake3_hash))
    }

    /// Capture exact `(id, hlc_sort/updated_at)` preconditions for expired resolved process logs
    /// so `stage_local_snapshot` and `activate_staged_snapshot` prune the exact same set (`B02-7`).
    /// Never physically deletes `deleted = 1` rows on memories/recipes/edges/set_items (`P1-02`).
    pub fn plan_expired_prunes(
        conn: &Connection,
        retention_days: u32,
        now_dt: DateTime<Utc>,
    ) -> Result<PrunePlan> {
        if retention_days == 0 {
            return Ok(PrunePlan::default());
        }
        let proc_cutoff = kernel_core::models::checked_sub_days_utc(now_dt, i64::from(retention_days))
            .ok_or_else(|| anyhow!("retention_days {} out of supported date range", retention_days))?
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let recall_traces: Vec<(String, String)> = {
            let mut stmt = conn.prepare(
                "SELECT trace_id, updated_at FROM recall_traces
                 WHERE outcome NOT IN ('missed', 'stale') AND updated_at < ?1",
            )?;
            let rows = stmt.query_map([&proc_cutoff], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let learnings: Vec<PruneLearningCandidate> = {
            let sql = format!(
                "SELECT id, hlc_sort, status, promoted_memory_ids_json, timestamp FROM learnings
                 WHERE {} AND timestamp < ?1",
                crate::schema::REVIEWED_LEARNING_STATUS_SQL
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([&proc_cutoff], |r| {
                Ok(PruneLearningCandidate {
                    id: r.get(0)?,
                    hlc_sort: r.get(1)?,
                    status: r.get(2)?,
                    promoted_json: r.get(3)?,
                    timestamp: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let reflection_proposals: Vec<PruneProposalCandidate> = {
            let mut stmt = conn.prepare(
                "SELECT id, hlc_sort, status, COALESCE(resolved_at, created_at)
                 FROM reflection_proposals WHERE status != 'pending' AND created_at < ?1",
            )?;
            let rows = stmt.query_map([&proc_cutoff], |r| {
                Ok(PruneProposalCandidate {
                    id: r.get(0)?,
                    hlc_sort: r.get(1)?,
                    status: r.get(2)?,
                    resolved_or_created_at: r.get(3)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(PrunePlan {
            recall_traces,
            learnings,
            reflection_proposals,
        })
    }

    fn prune_learning_candidate(tx: &Transaction<'_>, lrn: &PruneLearningCandidate) -> Result<usize> {
        let nat_key: String = tx
            .query_row(
                "SELECT COALESCE(external_dl_id, '') FROM learnings WHERE id = ?1",
                [&lrn.id],
                |r| r.get(0),
            )
            .ok()
            .unwrap_or_default();
        let del_sql = format!(
            "DELETE FROM learnings WHERE id = ?1 AND hlc_sort = ?2 AND status = ?3 AND promoted_memory_ids_json = ?4 AND {}",
            crate::schema::REVIEWED_LEARNING_STATUS_SQL
        );
        let del = tx.execute(
            &del_sql,
            rusqlite::params![&lrn.id, &lrn.hlc_sort, &lrn.status, &lrn.promoted_json],
        )?;
        if del == 0 {
            return Ok(0);
        }
        let fts_del = tx.execute("DELETE FROM learnings_fts WHERE learning_id = ?1", [&lrn.id])?;
        crate::apply::mark_tombstone_pruned(tx, &crate::apply::TombstoneUpsert {
            entity_kind: crate::apply::KIND_LEARNING,
            entity_id: &lrn.id,
            natural_key: &nat_key,
            hlc_sort: &lrn.hlc_sort,
            source_op_id: "",
            terminal_status: &lrn.status,
            pruned_through_hlc: &lrn.hlc_sort,
            payload_json: &lrn.promoted_json,
            updated_at: "",
        })?;
        Ok(del + fts_del)
    }

    /// Execute a previously captured `PrunePlan` using exact per-row preconditions and preserving
    /// monotonic `entity_tombstones.pruned_through_hlc` suppression fences so neither old offline
    /// snapshots nor subsequent status-only/feedback ops can cause replica divergence (`P1-02`).
    /// Returns `(pruned_rows, had_precondition_mismatch)`.
    pub fn execute_prune_plan_checked(tx: &Transaction<'_>, plan: &PrunePlan) -> Result<(usize, bool)> {
        let mut pruned = 0usize;
        let mut mismatch = false;
        for (trace_id, updated_at) in &plan.recall_traces {
            let del = tx.execute(
                "DELETE FROM recall_traces
                 WHERE trace_id = ?1 AND updated_at = ?2 AND outcome NOT IN ('missed', 'stale')",
                rusqlite::params![trace_id, updated_at],
            )?;
            if del > 0 {
                pruned += del;
                crate::apply::mark_tombstone_pruned(tx, &crate::apply::TombstoneUpsert {
                    entity_kind: crate::apply::KIND_RECALL_TRACE,
                    entity_id: trace_id,
                    natural_key: "",
                    hlc_sort: crate::apply::PERMANENT_PRUNE_HLC,
                    source_op_id: "",
                    terminal_status: "pruned",
                    pruned_through_hlc: crate::apply::PERMANENT_PRUNE_HLC,
                    payload_json: "",
                    updated_at,
                })?;
            } else {
                mismatch = true;
            }
        }
        for lrn in &plan.learnings {
            let del = Self::prune_learning_candidate(tx, lrn)?;
            if del > 0 {
                pruned += del;
            } else {
                mismatch = true;
            }
        }
        for prp in &plan.reflection_proposals {
            let del = tx.execute(
                "DELETE FROM reflection_proposals WHERE id = ?1 AND hlc_sort = ?2 AND status = ?3 AND COALESCE(resolved_at, created_at) = ?4",
                rusqlite::params![&prp.id, &prp.hlc_sort, &prp.status, &prp.resolved_or_created_at],
            )?;
            if del > 0 {
                pruned += del;
                crate::apply::mark_tombstone_pruned(tx, &crate::apply::TombstoneUpsert {
                    entity_kind: crate::apply::KIND_REFLECTION_PROPOSAL, entity_id: &prp.id, natural_key: "",
                    hlc_sort: &prp.hlc_sort, source_op_id: "", terminal_status: &prp.status,
                    pruned_through_hlc: &prp.hlc_sort,
                    payload_json: "", updated_at: &prp.resolved_or_created_at,
                })?;
            } else {
                mismatch = true;
            }
        }
        Ok((pruned, mismatch))
    }

    pub fn execute_prune_plan(tx: &Transaction<'_>, plan: &PrunePlan) -> Result<usize> {
        Ok(Self::execute_prune_plan_checked(tx, plan)?.0)
    }

    /// Prune expired resolved process logs in-place inside `tx` while retaining permanent
    /// `entity_tombstones` receipts so `live_counts` and exported snapshots remain 1:1 identical.
    pub fn prune_expired_rows_in_conn(
        tx: &Transaction<'_>,
        retention_days: u32,
        now_dt: DateTime<Utc>,
    ) -> Result<usize> {
        let plan = Self::plan_expired_prunes(tx, retention_days, now_dt)?;
        Self::execute_prune_plan(tx, &plan)
    }

    pub fn query_max_applied_hlc(conn: &Connection) -> Result<Option<Hlc>> {
        conn.query_row(
            "SELECT hlc_ms, hlc_log, replica_id FROM applied_ops
             ORDER BY hlc_ms DESC, hlc_log DESC, replica_id DESC LIMIT 1",
            [],
            |r| {
                let ms: i64 = r.get(0)?;
                let log: i64 = r.get(1)?;
                let rep: String = r.get(2)?;
                Ok(Hlc::new(ms, log.max(0) as u32, rep))
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Strict fail-closed manifest contract for `SNAPSHOT_FORMAT_VERSION` snapshots.
    pub fn compute_retention_summary(conn: &Connection) -> Result<RetentionSummary> {
        let map = crate::apply::load_pruned_retention_map(conn)?;
        Ok(RetentionSummary::from_pruned_map(&map))
    }

    pub fn validate_manifest_contract(manifest: &SnapshotManifest) -> Result<()> {
        Self::validate_manifest_contract_with_source(
            manifest,
            kernel_core::upgrade::UpgradeSource::Local,
        )
    }

    pub fn validate_manifest_contract_with_source(
        manifest: &SnapshotManifest,
        source: kernel_core::upgrade::UpgradeSource,
    ) -> Result<()> {
        crate::capabilities::check_snapshot_format_version(
            u64::from(manifest.format_v),
            manifest.min_cli_version.clone(),
            source,
        )?;
        if !manifest.covered_frontier.is_empty() && manifest.covered_segment_names.is_empty() {
            return Err(anyhow!(
                "invalid snapshot manifest '{}': non-empty covered_frontier requires exact covered_segment_names",
                manifest.snapshot_id
            ));
        }
        if let Some(ref max_hlc) = manifest.max_hlc {
            max_hlc
                .validate()
                .map_err(|e| anyhow!("invalid snapshot manifest max_hlc: {}", e))?;
        }
        Ok(())
    }

    pub fn create_local_snapshot(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        covered_segment_names: BTreeSet<String>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
    ) -> Result<SnapshotManifest> {
        let manifest = Self::write_staged_local_snapshot(
            conn,
            store_dir,
            covered_frontier,
            covered_segment_names,
            max_hlc,
            max_raw_chunk_bytes,
        )?;
        Self::activate_local_snapshot(store_dir, &manifest.snapshot_id)?;
        Ok(manifest)
    }

    pub fn activate_local_snapshot(store_dir: &Path, snapshot_id: &str) -> Result<()> {
        let m_path = Self::manifest_path(store_dir, snapshot_id);
        if !m_path.exists() {
            return Err(anyhow!(
                "cannot activate local snapshot '{}': manifest file does not exist",
                snapshot_id
            ));
        }
        atomic_write_json(
            &Self::latest_pointer_path(store_dir),
            &LatestSnapshotPointer {
                snapshot_id: snapshot_id.to_string(),
            },
        )
    }

    pub fn latest_pointer_snapshot_id(store_dir: &Path) -> Result<Option<String>> {
        let ptr_path = Self::latest_pointer_path(store_dir);
        if !ptr_path.exists() {
            return Ok(None);
        }
        let raw = fs::read(&ptr_path)?;
        let ptr: LatestSnapshotPointer = serde_json::from_slice(&raw)?;
        Ok(Some(ptr.snapshot_id))
    }

    /// Remove a staged manifest ONLY when `snapshots/latest.json` does not reference it (`R13-P1-10`).
    /// Fails closed if `latest.json` exists and cannot be parsed so a post-rename directory-fsync
    /// failure can never unlink a newly activated snapshot manifest.
    pub fn remove_staged_manifest(store_dir: &Path, snapshot_id: &str) {
        let ptr_path = Self::latest_pointer_path(store_dir);
        if ptr_path.exists() {
            match Self::latest_pointer_snapshot_id(store_dir) {
                Ok(Some(active_id)) if active_id == snapshot_id => return,
                Err(_) => return,
                Ok(_) => {}
            }
        }
        let _ = fs::remove_file(Self::manifest_path(store_dir, snapshot_id));
    }

    pub fn write_staged_local_snapshot(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        covered_segment_names: BTreeSet<String>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
    ) -> Result<SnapshotManifest> {
        Self::write_staged_local_snapshot_with_budget(
            conn,
            store_dir,
            covered_frontier,
            covered_segment_names,
            max_hlc,
            max_raw_chunk_bytes,
            kernel_core::limits::PersistenceBudget::default_budget().max_snapshot_compressed_bytes,
        )
    }

    pub fn write_staged_local_snapshot_with_budget(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        covered_segment_names: BTreeSet<String>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
        max_compressed_chunk_bytes: usize,
    ) -> Result<SnapshotManifest> {
        Ok(Self::write_staged_local_snapshot_with_stats_and_budget(
            conn,
            store_dir,
            covered_frontier,
            covered_segment_names,
            max_hlc,
            max_raw_chunk_bytes,
            max_compressed_chunk_bytes,
        )?
        .0)
    }

    pub fn write_staged_local_snapshot_with_stats(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        covered_segment_names: BTreeSet<String>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
    ) -> Result<(SnapshotManifest, SnapshotWriteStats)> {
        Self::write_staged_local_snapshot_with_stats_and_budget(
            conn,
            store_dir,
            covered_frontier,
            covered_segment_names,
            max_hlc,
            max_raw_chunk_bytes,
            kernel_core::limits::PersistenceBudget::default_budget().max_snapshot_compressed_bytes,
        )
    }

    pub fn write_staged_local_snapshot_with_stats_and_budget(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        covered_segment_names: BTreeSet<String>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
        max_compressed_chunk_bytes: usize,
    ) -> Result<(SnapshotManifest, SnapshotWriteStats)> {
        write::write_staged_local_snapshot_with_stats(
            conn,
            store_dir,
            write::SnapshotFrontierSpec {
                covered_frontier,
                covered_segment_names,
                max_hlc,
            },
            max_raw_chunk_bytes,
            max_compressed_chunk_bytes,
        )
    }

    /// Extract the exact monotonic retention map `(entity_kind, entity_id) -> pruned_through_hlc`
    /// from a verified snapshot's core chunks (reading downloaded chunks or local cache).
    pub fn extract_pruned_retention_map_from_chunks(
        store_dir: &Path,
        manifest: &SnapshotManifest,
        downloaded_chunks: &[(String, Vec<u8>)],
    ) -> Result<BTreeMap<(String, String), String>> {
        let downloaded_map: HashMap<&str, &[u8]> = downloaded_chunks
            .iter()
            .map(|(h, bytes)| (h.as_str(), bytes.as_slice()))
            .collect();
        let mut pruned_map = BTreeMap::new();
        for ch in manifest.chunks.iter().filter(|c| c.kind == "core") {
            let owned;
            let compressed: &[u8] = if let Some(b) = downloaded_map.get(ch.blake3_hash.as_str()) {
                b
            } else {
                owned = fs::read(Self::chunk_path(store_dir, &ch.blake3_hash))
                    .context("read local snapshot chunk for retention check")?;
                &owned
            };
            let raw = kernel_core::limits::zstd_decode_bounded(
                compressed,
                kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
                "snapshot chunk",
            )
            .context("decompress snapshot chunk for retention check")?;
            let text = String::from_utf8(raw)?;
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                if let SnapshotRecord::EntityTombstone(t) = serde_json::from_str(line)? {
                    if !t.pruned_through_hlc.is_empty() {
                        let entry = pruned_map
                            .entry((t.entity_kind, t.entity_id))
                            .or_insert_with(String::new);
                        if t.pruned_through_hlc > *entry {
                            *entry = t.pruned_through_hlc;
                        }
                    }
                }
            }
        }
        Ok(pruned_map)
    }

    pub fn has_valid_local_chunk(store_dir: &Path, expected_hash: &str) -> bool {
        let path = Self::chunk_path(store_dir, expected_hash);
        let Ok(bytes) = fs::read(&path) else {
            return false;
        };
        blake3::hash(&bytes).to_hex().as_str() == expected_hash
    }

    pub fn stage_remote_snapshot_locally(
        store_dir: &Path,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
    ) -> Result<()> {
        Self::validate_manifest_contract(manifest)?;
        fs::create_dir_all(Self::manifests_dir(store_dir))?;
        fs::create_dir_all(Self::chunks_dir(store_dir))?;
        for (hash, zst_bytes) in chunks {
            let actual = blake3::hash(zst_bytes).to_hex().to_string();
            if &actual != hash {
                return Err(anyhow!(
                    "snapshot chunk BLAKE3 mismatch: expected {}, got {}",
                    hash,
                    actual
                ));
            }
            if !Self::has_valid_local_chunk(store_dir, hash) {
                let path = Self::chunk_path(store_dir, hash);
                atomic_write_bytes(&path, zst_bytes)?;
            }
        }
        atomic_write_json(
            &Self::manifest_path(store_dir, &manifest.snapshot_id),
            manifest,
        )?;
        Ok(())
    }

    pub fn save_remote_snapshot_locally(
        store_dir: &Path,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
    ) -> Result<()> {
        Self::stage_remote_snapshot_locally(store_dir, manifest, chunks)?;
        Self::activate_local_snapshot(store_dir, &manifest.snapshot_id)
    }

    pub fn parse_manifest_bytes_checked(
        raw: &[u8],
        source: kernel_core::upgrade::UpgradeSource,
    ) -> Result<SnapshotManifest> {
        parse_snapshot_manifest_checked(raw, source)
    }

    pub fn load_local_manifest_by_id(
        store_dir: &Path,
        snapshot_id: &str,
    ) -> Result<SnapshotManifest> {
        let m_path = Self::manifest_path(store_dir, snapshot_id);
        if !m_path.exists() {
            return Err(anyhow!(
                "local snapshot manifest '{}' does not exist",
                snapshot_id
            ));
        }
        let raw_m = fs::read(&m_path)
            .with_context(|| format!("read local snapshot manifest '{}'", m_path.display()))?;
        let manifest = Self::parse_manifest_bytes_checked(
            &raw_m,
            kernel_core::upgrade::UpgradeSource::Local,
        )?;
        if manifest.snapshot_id != snapshot_id {
            return Err(anyhow!(
                "local snapshot manifest id mismatch: expected '{}', manifest has '{}'",
                snapshot_id,
                manifest.snapshot_id
            ));
        }
        Ok(manifest)
    }

    pub fn load_latest_local_manifest(store_dir: &Path) -> Result<Option<SnapshotManifest>> {
        let ptr_path = Self::latest_pointer_path(store_dir);
        if !ptr_path.exists() {
            return Ok(None);
        }
        let raw_ptr = fs::read_to_string(&ptr_path).context("read snapshots/latest.json")?;
        let ptr: LatestSnapshotPointer =
            serde_json::from_str(&raw_ptr).context("parse snapshots/latest.json")?;
        let m_path = Self::manifest_path(store_dir, &ptr.snapshot_id);
        if !m_path.exists() {
            return Err(anyhow!(
                "local snapshot manifest '{}' referenced by snapshots/latest.json is missing",
                ptr.snapshot_id
            ));
        }
        let manifest = Self::load_local_manifest_by_id(store_dir, &ptr.snapshot_id)?;
        Ok(Some(manifest))
    }

    /// Garbage-collect superseded local snapshot manifests and unreferenced local chunk files,
    /// returning `(removed_count, unlink_warnings)` and refusing to delete anything if the target
    /// `keep_snapshot_id` manifest is missing.
    pub fn gc_old_local_snapshots_with_warnings(
        store_dir: &Path,
        keep_snapshot_id: &str,
    ) -> Result<(usize, Vec<String>)> {
        Self::gc_old_local_snapshots_protecting_with_warnings(
            store_dir,
            keep_snapshot_id,
            &HashSet::new(),
        )
    }

    fn verify_gc_candidate_manifest(path: &Path, fname: &str) -> Result<()> {
        let cand_raw = fs::read(path)
            .with_context(|| format!("refusing to GC: failed reading candidate manifest {fname}"))?;
        let cand_val: serde_json::Value = serde_json::from_slice(&cand_raw).with_context(|| {
            format!("refusing to GC local snapshots: candidate manifest {fname} is not valid JSON")
        })?;
        crate::capabilities::probe_snapshot_manifest_header(
            &cand_val,
            kernel_core::upgrade::UpgradeSource::Local,
        )
        .with_context(|| {
            format!(
                "refusing to GC local snapshots: candidate manifest {fname} uses incompatible format"
            )
        })
    }

    fn collect_gc_manifests(
        store_dir: &Path,
        m_dir: &Path,
        keep_snapshot_id: &str,
        protected_snapshot_ids: &HashSet<String>,
    ) -> Result<(HashSet<String>, Vec<(PathBuf, String)>)> {
        let keep_path = Self::manifest_path(store_dir, keep_snapshot_id);
        if !keep_path.exists() {
            return Err(anyhow!(
                "refusing to GC local snapshots: target manifest '{}' does not exist",
                keep_snapshot_id
            ));
        }
        let raw = fs::read(&keep_path).context("read keep snapshot manifest")?;
        let m = Self::parse_manifest_bytes_checked(
            &raw,
            kernel_core::upgrade::UpgradeSource::Local,
        )
        .context("parse keep snapshot manifest")?;
        let mut referenced_hashes: HashSet<String> =
            m.chunks.into_iter().map(|ch| ch.blake3_hash).collect();
        let mut keep_fnames: HashSet<String> =
            HashSet::from([format!("{}.json", keep_snapshot_id)]);
        for pid in protected_snapshot_ids {
            keep_fnames.insert(format!("{}.json", pid));
            let p_path = Self::manifest_path(store_dir, pid);
            if p_path.exists() {
                let p_raw = fs::read(&p_path)
                    .with_context(|| format!("read protected snapshot manifest '{}'", pid))?;
                let pm = Self::parse_manifest_bytes_checked(
                    &p_raw,
                    kernel_core::upgrade::UpgradeSource::Local,
                )
                .with_context(|| {
                    format!("refusing to GC: protected manifest '{}' unreadable", pid)
                })?;
                referenced_hashes.extend(pm.chunks.into_iter().map(|ch| ch.blake3_hash));
            }
        }
        let mut removable = Vec::new();
        for entry in fs::read_dir(m_dir)? {
            let p = entry?.path();
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if fname.ends_with(".json") && !keep_fnames.contains(&fname) {
                Self::verify_gc_candidate_manifest(&p, &fname)?;
                removable.push((p, fname));
            }
        }
        Ok((referenced_hashes, removable))
    }

    /// Garbage-collect superseded local snapshot manifests and unreferenced local chunk files,
    /// protecting both `keep_snapshot_id` and any in-flight staged snapshot IDs (`B03-6`).
    pub fn gc_old_local_snapshots_protecting_with_warnings(
        store_dir: &Path,
        keep_snapshot_id: &str,
        protected_snapshot_ids: &HashSet<String>,
    ) -> Result<(usize, Vec<String>)> {
        let m_dir = Self::manifests_dir(store_dir);
        let c_dir = Self::chunks_dir(store_dir);
        if !m_dir.exists() && !c_dir.exists() {
            return Ok((0, Vec::new()));
        }
        let (referenced_hashes, removable_manifests) =
            Self::collect_gc_manifests(store_dir, &m_dir, keep_snapshot_id, protected_snapshot_ids)?;

        let mut removed = 0usize;
        let mut warnings = Vec::new();
        for (p, fname) in removable_manifests {
            remove_file_or_warn(
                &p,
                &format!("old snapshot manifest {}", fname),
                &mut removed,
                &mut warnings,
            );
        }
        if c_dir.exists() {
            for entry in fs::read_dir(&c_dir)? {
                let p = entry?.path();
                let fname = p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if let Some(hash) = fname.strip_suffix(".chunk.zst") {
                    if !referenced_hashes.contains(hash) {
                        remove_file_or_warn(&p, &format!("unreferenced snapshot chunk {}", fname), &mut removed, &mut warnings);
                    }
                }
            }
        }
        Ok((removed, warnings))
    }

    /// Garbage-collect superseded local snapshot manifests and unreferenced local chunk files.
    pub fn gc_old_local_snapshots(store_dir: &Path, keep_snapshot_id: &str) -> Result<usize> {
        let (removed, warnings) =
            Self::gc_old_local_snapshots_with_warnings(store_dir, keep_snapshot_id)?;
        if !warnings.is_empty() {
            return Err(anyhow!(warnings.join("; ")));
        }
        Ok(removed)
    }

    /// Deterministically load all chunks referenced by `manifest` into `tx`, verifying every
    /// chunk's BLAKE3 hash and rebuilding all derived FTS5 indexes.
    pub fn restore_snapshot_in_tx(
        tx: &Transaction<'_>,
        store_dir: &Path,
        data_store_dir: Option<&Path>,
        manifest: &SnapshotManifest,
    ) -> Result<usize> {
        let total_rows = restore::restore_snapshot_chunks_in_tx(
            tx,
            store_dir,
            data_store_dir,
            manifest,
            false,
            &BTreeSet::new(),
        )?;
        let frontier_json = serde_json::to_string(&manifest.covered_frontier)?;
        tx.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('covered_frontier', ?1)",
            [&frontier_json],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('latest_snapshot_id', ?1)",
            [&manifest.snapshot_id],
        )?;
        Ok(total_rows)
    }

    /// Merge records from another snapshot into an already-populated SQLite transaction,
    /// preserving disjoint local rows and applying deterministic LWW on HLC-keyed collisions.
    pub fn merge_snapshot_in_tx(
        tx: &Transaction<'_>,
        store_dir: &Path,
        data_store_dir: Option<&Path>,
        manifest: &SnapshotManifest,
    ) -> Result<usize> {
        Self::merge_snapshot_with_forked_replicas_in_tx(
            tx,
            store_dir,
            data_store_dir,
            manifest,
            &BTreeSet::new(),
        )
    }

    /// Merge records from another snapshot into an already-populated SQLite transaction while
    /// re-attributing conflicting `MemorySnapRow`s whose content owner is in `forked_replicas`
    /// so snapshot-vs-snapshot same-replica backup forks never drop a diverged branch (`P0-01`).
    pub fn merge_snapshot_with_forked_replicas_in_tx(
        tx: &Transaction<'_>,
        store_dir: &Path,
        data_store_dir: Option<&Path>,
        manifest: &SnapshotManifest,
        forked_replicas: &BTreeSet<String>,
    ) -> Result<usize> {
        restore::restore_snapshot_chunks_in_tx(
            tx,
            store_dir,
            data_store_dir,
            manifest,
            true,
            forked_replicas,
        )
    }
}

pub fn parse_snapshot_manifest_checked(
    raw: &[u8],
    source: kernel_core::upgrade::UpgradeSource,
) -> Result<SnapshotManifest> {
    let val: serde_json::Value = serde_json::from_slice(raw).context("parse snapshot manifest")?;
    crate::capabilities::probe_snapshot_manifest_header(&val, source)?;
    let manifest: SnapshotManifest =
        serde_json::from_value(val).context("parse snapshot manifest")?;
    SnapshotManager::validate_manifest_contract_with_source(&manifest, source)?;
    Ok(manifest)
}

fn remove_file_or_warn(path: &Path, label: &str, removed: &mut usize, warnings: &mut Vec<String>) {
    match fs::remove_file(path) {
        Ok(()) => *removed += 1,
        Err(err) => {
            let msg = format!("failed to remove {}: {}", label, err);
            tracing::warn!("{}", msg);
            warnings.push(msg);
        }
    }
}
