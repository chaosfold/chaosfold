use crate::apply::{
    index_transcript_chunk_bytes, reindex_learning_fts, reindex_memory_fts,
    reindex_transcript_turn_fts, reindex_workstream_fts, reindex_workstream_ref_fts,
};
use crate::replica::{atomic_write_bytes, atomic_write_json};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use kernel_core::hlc::Hlc;
use kernel_core::models::{new_ulid, now_utc_rfc3339, TodoAttachment};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const SNAPSHOT_FORMAT_VERSION: u32 = 1;
pub const REFS_BUCKET_COUNT: usize = 8;
pub const MAX_RAW_CHUNK_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotChunkMeta {
    pub kind: String, // "core" | "refs"
    pub bucket: Option<u8>,
    pub seq: u32,
    pub blake3_hash: String,
    pub raw_bytes: u64,
    pub compressed_bytes: u64,
    pub row_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotManifest {
    pub snapshot_id: String,
    pub format_v: u32,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hlc: Option<Hlc>,
    #[serde(default)]
    pub covered_frontier: BTreeMap<String, u64>,
    #[serde(default)]
    pub chunks: Vec<SnapshotChunkMeta>,
    #[serde(default)]
    pub table_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LatestSnapshotPointer {
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalCompactReport {
    pub snapshot_id: String,
    pub chunks_total: usize,
    pub compressed_bytes: u64,
    pub covered_replicas: usize,
    pub covered_segments_pruned: usize,
    pub old_snapshots_pruned: usize,
    pub expired_rows_pruned: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StagedLocalSnapshot {
    pub manifest: SnapshotManifest,
    pub retention_days: u32,
    pub prune_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SnapshotRestoreReport {
    pub snapshot_id: String,
    pub chunks_loaded: usize,
    pub rows_loaded: usize,
    pub tail_segments_replayed: usize,
    pub tail_ops_applied: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub current_state: String,
    #[serde(default)]
    pub cautions_json: String,
    #[serde(default)]
    pub decisions_json: String,
    #[serde(default)]
    pub blockers_json: String,
    #[serde(default)]
    pub open_questions_json: String,
    #[serde(default)]
    pub next_steps_json: String,
    #[serde(default)]
    pub touched_files_json: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub repo_refs_json: String,
    #[serde(default)]
    pub canvas_layout_json: String,
    pub revision: String,
    pub hlc_sort: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamRefSnapRow {
    pub id: String,
    pub workstream_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub content_md: String,
    #[serde(default)]
    pub metadata_json: String,
    #[serde(default)]
    pub hlc_sort: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub workstream_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub blocker_reason: String,
    #[serde(default)]
    pub tags_json: String,
    #[serde(default)]
    pub attachments_json: String,
    pub revision: String,
    pub hlc_sort: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub key: String,
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub is_init: i64,
    #[serde(default)]
    pub freshness_profile: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub component: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub actionability: String,
    #[serde(default)]
    pub recurrence_count: i64,
    pub last_updated_at: String,
    #[serde(default)]
    pub last_confirmed_at: Option<String>,
    #[serde(default)]
    pub verification_status: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub body_base_op_id: String,
    #[serde(default)]
    pub conflict_branches_json: String,
    pub revision: String,
    pub hlc_sort: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryIdAliasSnapRow {
    pub alias_id: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEdgeSnapRow {
    pub src_id: String,
    pub kind: String,
    pub dst_id: String,
    pub last_hlc: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySetItemSnapRow {
    pub memory_id: String,
    pub field: String,
    pub value: String,
    pub last_hlc: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryActivationSnapRow {
    pub memory_key: String,
    #[serde(default)]
    pub citation_days: i64,
    #[serde(default)]
    pub last_cited_day: String,
    #[serde(default)]
    pub cited_days_mask: i64,
    #[serde(default)]
    pub fast_energy: f64,
    #[serde(default)]
    pub slow_energy: f64,
    #[serde(default)]
    pub ref_ts: String,
    #[serde(default)]
    pub last_touched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub external_dl_id: Option<String>,
    pub timestamp: String,
    #[serde(default)]
    pub source_workstream_id: Option<String>,
    #[serde(default)]
    pub source_slug: String,
    #[serde(default)]
    pub source_sections: String,
    #[serde(default)]
    pub learning_type: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub why_reusable: String,
    #[serde(default)]
    pub suggested_targets_json: String,
    #[serde(default)]
    pub related_files_json: String,
    #[serde(default)]
    pub see_also: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub promoted_memory_ids_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEventSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub timestamp: String,
    #[serde(default)]
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub todo_id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub files_json: String,
    #[serde(default)]
    pub commit_sha: String,
    #[serde(default)]
    pub metadata_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    pub storage_mode: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub mount_name: String,
    #[serde(default)]
    pub remote_prefix: String,
    #[serde(default)]
    pub local_blob_sha256: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub byte_size: i64,
    #[serde(default)]
    pub object_count: i64,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub schema_json: String,
    #[serde(default)]
    pub descriptor_json: String,
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub tags_json: String,
    #[serde(default)]
    pub derived_from_json: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub verification_status: String,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub uri: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub tier: String,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub input_assets_json: String,
    #[serde(default)]
    pub output_asset: String,
    #[serde(default)]
    pub assertions_json: String,
    #[serde(default)]
    pub provenance_json: String,
    #[serde(default)]
    pub verification_status: String,
    pub revision: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalRunSnapRow {
    pub run_id: String,
    pub case_id: String,
    #[serde(default)]
    pub scope_id: String,
    pub verdict: String,
    #[serde(default)]
    pub trace_id: String,
    #[serde(default)]
    pub summary_json: String,
    pub ran_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub case_id: String,
    #[serde(default)]
    pub suite: String,
    #[serde(default)]
    pub case_type: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub active_answer_id: String,
    #[serde(default)]
    pub current_answer_json: String,
    #[serde(default)]
    pub answer_history_json: String,
    #[serde(default)]
    pub evidence_json: String,
    #[serde(default)]
    pub diagnostics_json: String,
    #[serde(default)]
    pub tags_json: String,
    #[serde(default)]
    pub hlc_sort: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallTraceSnapRow {
    pub trace_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub steps_json: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub missing_target: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectionProposalSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    pub kind: String,
    #[serde(default)]
    pub status: String,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub target_memory_key: String,
    #[serde(default)]
    pub payload_json: String,
    #[serde(default)]
    pub source_trace_ids_json: String,
    #[serde(default)]
    pub source_learning_ids_json: String,
    #[serde(default)]
    pub source_turn_refs_json: String,
    #[serde(default)]
    pub dream_run_id: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSessionSnapRow {
    pub session_id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub turn_count: i64,
    #[serde(default)]
    pub user_turn_count: i64,
    #[serde(default)]
    pub signal_count: i64,
    #[serde(default)]
    pub dreamed_up_to_turn: i64,
    #[serde(default)]
    pub first_ts: String,
    #[serde(default)]
    pub last_ts: String,
    #[serde(default)]
    pub purged: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptChunkSnapRow {
    pub chunk_id: String,
    pub session_id: String,
    pub blob_rel_path: String,
    pub blake3_hash: String,
    pub start_turn_index: i64,
    pub end_turn_index: i64,
    pub turn_count: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptRemoteObjectSnapRow {
    pub destination_id: String,
    pub remote_key: String,
    pub session_id: String,
    pub chunk_id: String,
    #[serde(default)]
    pub blake3_hash: String,
    #[serde(default)]
    pub encrypted: i64,
    #[serde(default)]
    pub deleted: i64,
    #[serde(default)]
    pub updated_at: String,
}

fn default_empty_json_obj() -> String {
    "{}".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamRunSnapRow {
    pub run_id: String,
    #[serde(default)]
    pub scope_id: String,
    pub mode: String,
    pub status: String,
    pub executor: String,
    #[serde(default)]
    pub lease_expires_at: String,
    #[serde(default)]
    pub sessions_covered_json: String,
    #[serde(default = "default_empty_json_obj")]
    pub session_watermarks_json: String,
    #[serde(default)]
    pub turns_scanned: i64,
    #[serde(default)]
    pub proposals_created: i64,
    #[serde(default)]
    pub notes: String,
    pub started_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyNoteSnapRow {
    pub date: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub user_notes: String,
    #[serde(default)]
    pub highlights_json: String,
    #[serde(default)]
    pub tags_json: String,
    pub revision: String,
    pub hlc_sort: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "d", rename_all = "snake_case")]
pub enum SnapshotRecord {
    Workstream(WorkstreamSnapRow),
    WorkstreamRef(WorkstreamRefSnapRow),
    Todo(TodoSnapRow),
    Memory(MemorySnapRow),
    MemoryIdAlias(MemoryIdAliasSnapRow),
    MemoryEdge(MemoryEdgeSnapRow),
    MemorySetItem(MemorySetItemSnapRow),
    MemoryActivation(MemoryActivationSnapRow),
    Learning(LearningSnapRow),
    TimelineEvent(TimelineEventSnapRow),
    Asset(AssetSnapRow),
    Recipe(RecipeSnapRow),
    EvalCase(EvalCaseSnapRow),
    EvalRun(EvalRunSnapRow),
    RecallTrace(RecallTraceSnapRow),
    ReflectionProposal(ReflectionProposalSnapRow),
    TranscriptSession(TranscriptSessionSnapRow),
    TranscriptChunk(TranscriptChunkSnapRow),
    TranscriptRemoteObject(TranscriptRemoteObjectSnapRow),
    DreamRun(DreamRunSnapRow),
    DailyNote(DailyNoteSnapRow),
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

    /// Prune expired resolved process logs and aged soft-delete tombstones in-place inside `conn`
    /// so `live_counts` and exported snapshots remain strictly 1:1 identical (`chaosfold doctor`).
    pub fn prune_expired_rows_in_conn(
        conn: &Connection,
        retention_days: u32,
        now_dt: DateTime<Utc>,
    ) -> Result<usize> {
        if retention_days == 0 {
            return Ok(0);
        }
        let proc_cutoff = (now_dt - Duration::days(retention_days as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let tomb_dt = now_dt - Duration::days((retention_days as i64) * 2);
        let tomb_cutoff = tomb_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
        let tomb_hlc_prefix = format!("{:016}-", tomb_dt.timestamp_millis().max(0));

        let mut pruned = 0usize;
        pruned += conn.execute(
            "DELETE FROM recall_traces WHERE outcome NOT IN ('missed', 'stale') AND updated_at < ?1",
            [&proc_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM learnings_fts WHERE learning_id IN (
                SELECT id FROM learnings WHERE status != 'inbox' AND timestamp < ?1
            )",
            [&proc_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM learnings WHERE status != 'inbox' AND timestamp < ?1",
            [&proc_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM reflection_proposals WHERE status != 'pending' AND created_at < ?1",
            [&proc_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM workstream_refs_fts WHERE workstream_id IN (
                SELECT id FROM workstreams WHERE deleted != 0 AND updated_at < ?1
            )",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM workstream_refs WHERE workstream_id IN (
                SELECT id FROM workstreams WHERE deleted != 0 AND updated_at < ?1
            )",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM workstreams WHERE deleted != 0 AND updated_at < ?1",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM todos WHERE deleted != 0 AND updated_at < ?1",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM memories WHERE deleted != 0 AND last_updated_at < ?1",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM assets WHERE deleted != 0 AND updated_at < ?1",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM recipes WHERE deleted != 0 AND updated_at < ?1",
            [&tomb_cutoff])?;
        pruned += conn.execute(
            "DELETE FROM memory_edges WHERE deleted != 0 AND last_hlc < ?1",
            [&tomb_hlc_prefix])?;
        pruned += conn.execute(
            "DELETE FROM memory_set_items WHERE deleted != 0 AND last_hlc < ?1",
            [&tomb_hlc_prefix])?;
        Ok(pruned)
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

    pub fn create_local_snapshot(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
    ) -> Result<SnapshotManifest> {
        let manifest = Self::write_staged_local_snapshot(
            conn,
            store_dir,
            covered_frontier,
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

    pub fn remove_staged_manifest(store_dir: &Path, snapshot_id: &str) {
        let _ = fs::remove_file(Self::manifest_path(store_dir, snapshot_id));
    }

    pub fn write_staged_local_snapshot(
        conn: &Connection,
        store_dir: &Path,
        covered_frontier: BTreeMap<String, u64>,
        max_hlc: Option<Hlc>,
        max_raw_chunk_bytes: usize,
    ) -> Result<SnapshotManifest> {
        fs::create_dir_all(Self::manifests_dir(store_dir))?;
        fs::create_dir_all(Self::chunks_dir(store_dir))?;

        let chunk_limit = max_raw_chunk_bytes.max(512);
        let mut table_counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut core_records: Vec<SnapshotRecord> = Vec::new();
        let mut ws_ids = HashSet::new();

        // 1. workstreams (first so FK constraints on workstream_refs hold)
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, slug, title, status, goal, current_state, decisions_json,
                        blockers_json, open_questions_json, next_steps_json, touched_files_json,
                        provenance_json, repo_refs_json, canvas_layout_json, revision, hlc_sort,
                        created_at, updated_at, deleted, cautions_json
                 FROM workstreams ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_workstream_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                let item = row?;
                ws_ids.insert(item.id.clone());
                core_records.push(SnapshotRecord::Workstream(item));
                cnt += 1;
            }
            table_counts.insert("workstreams".into(), cnt);
        }

        // 2. todos (sanitize local_path)
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                        source, blocker_reason, tags_json, attachments_json, revision, hlc_sort,
                        created_at, updated_at, deleted
                 FROM todos ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_todo_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::Todo(row?));
                cnt += 1;
            }
            table_counts.insert("todos".into(), cnt);
        }

        // 3. memories
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                        description, body, pattern_key, component, kind, stage, actionability,
                        recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                        provenance_json, body_base_op_id, conflict_branches_json, revision,
                        hlc_sort, deleted
                 FROM memories ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_memory_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::Memory(row?));
                cnt += 1;
            }
            table_counts.insert("memories".into(), cnt);
        }

        // 3b. memory_id_aliases
        {
            let mut stmt = conn.prepare(
                "SELECT alias_id, canonical_id
                 FROM memory_id_aliases ORDER BY alias_id ASC")?;
            let rows = stmt.query_map([], map_memory_id_alias_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::MemoryIdAlias(row?));
                cnt += 1;
            }
            table_counts.insert("memory_id_aliases".into(), cnt);
        }

        // 4. memory_edges
        {
            let mut stmt = conn.prepare(
                "SELECT src_id, kind, dst_id, last_hlc, deleted
                 FROM memory_edges ORDER BY src_id ASC, kind ASC, dst_id ASC")?;
            let rows = stmt.query_map([], map_memory_edge_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::MemoryEdge(row?));
                cnt += 1;
            }
            table_counts.insert("memory_edges".into(), cnt);
        }

        // 5. memory_set_items
        {
            let mut stmt = conn.prepare(
                "SELECT memory_id, field, value, last_hlc, deleted
                 FROM memory_set_items ORDER BY memory_id ASC, field ASC, value ASC")?;
            let rows = stmt.query_map([], map_memory_set_item_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::MemorySetItem(row?));
                cnt += 1;
            }
            table_counts.insert("memory_set_items".into(), cnt);
        }

        // 6. memory_activation_stats
        {
            let mut stmt = conn.prepare(
                "SELECT memory_key, citation_days, last_cited_day, cited_days_mask,
                        fast_energy, slow_energy, ref_ts, last_touched_at
                 FROM memory_activation_stats ORDER BY memory_key ASC")?;
            let rows = stmt.query_map([], map_memory_activation_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::MemoryActivation(row?));
                cnt += 1;
            }
            table_counts.insert("memory_activation_stats".into(), cnt);
        }

        // 7. learnings
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id,
                        source_slug, source_sections, learning_type, pattern_key, summary,
                        details, why_reusable, suggested_targets_json, related_files_json,
                        see_also, status, promoted_memory_ids_json
                 FROM learnings ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_learning_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::Learning(row?));
                cnt += 1;
            }
            table_counts.insert("learnings".into(), cnt);
        }

        // 8. timeline_events
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, timestamp, workstream_id, todo_id, kind, summary,
                        details, files_json, commit_sha, metadata_json
                 FROM timeline_events ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_timeline_event_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::TimelineEvent(row?));
                cnt += 1;
            }
            table_counts.insert("timeline_events".into(), cnt);
        }

        // 9. assets
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                        mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size,
                        object_count, etag, schema_json, descriptor_json, current_version,
                        tags_json, derived_from_json, provenance_json, verification_status,
                        revision, created_at, updated_at, deleted
                 FROM assets ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_asset_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::Asset(row?));
                cnt += 1;
            }
            table_counts.insert("assets".into(), cnt);
        }

        // 10. recipes (local execution cache `last_run_at` / `last_run_status` excluded by design)
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, uri, title, description, tier, version, body,
                        input_assets_json, output_asset, assertions_json, provenance_json,
                        verification_status, revision, updated_at, deleted
                 FROM recipes ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_recipe_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::Recipe(row?));
                cnt += 1;
            }
            table_counts.insert("recipes".into(), cnt);
        }

        // 11. eval_cases
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                        active_answer_id, current_answer_json, answer_history_json,
                        evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at
                 FROM eval_cases ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_eval_case_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::EvalCase(row?));
                cnt += 1;
            }
            table_counts.insert("eval_cases".into(), cnt);
        }

        // 11b. eval_runs
        {
            let mut stmt = conn.prepare(
                "SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at
                 FROM eval_runs ORDER BY run_id ASC")?;
            let rows = stmt.query_map([], map_eval_run_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::EvalRun(row?));
                cnt += 1;
            }
            table_counts.insert("eval_runs".into(), cnt);
        }

        // 12. recall_traces
        {
            let mut stmt = conn.prepare(
                "SELECT trace_id, session_id, question, steps_json, outcome, notes,
                        missing_target, created_at, updated_at
                 FROM recall_traces ORDER BY trace_id ASC")?;
            let rows = stmt.query_map([], map_recall_trace_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::RecallTrace(row?));
                cnt += 1;
            }
            table_counts.insert("recall_traces".into(), cnt);
        }

        // 13. reflection_proposals
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, kind, status, title, rationale, target_memory_key,
                        payload_json, source_trace_ids_json, source_learning_ids_json,
                        source_turn_refs_json, dream_run_id, created_at, resolved_at
                 FROM reflection_proposals ORDER BY id ASC")?;
            let rows = stmt.query_map([], map_reflection_proposal_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::ReflectionProposal(row?));
                cnt += 1;
            }
            table_counts.insert("reflection_proposals".into(), cnt);
        }

        // 14. transcript_sessions
        {
            let mut stmt = conn.prepare(
                "SELECT session_id, scope_id, host, cwd, repo_root, workstream_id,
                        turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                        first_ts, last_ts, purged
                 FROM transcript_sessions ORDER BY session_id ASC")?;
            let rows = stmt.query_map([], map_transcript_session_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::TranscriptSession(row?));
                cnt += 1;
            }
            table_counts.insert("transcript_sessions".into(), cnt);
        }

        // 15. transcript_chunks (indexed_local stripped; hydrated lazily or from local blobs on restore)
        {
            let mut stmt = conn.prepare(
                "SELECT chunk_id, session_id, blob_rel_path, blake3_hash,
                        start_turn_index, end_turn_index, turn_count, created_at
                 FROM transcript_chunks ORDER BY chunk_id ASC")?;
            let rows = stmt.query_map([], map_transcript_chunk_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::TranscriptChunk(row?));
                cnt += 1;
            }
            table_counts.insert("transcript_chunks".into(), cnt);
        }

        // 15b. transcript_remote_objects (exact ownership + durable cleanup ledger)
        {
            let mut stmt = conn.prepare(
                "SELECT destination_id, remote_key, session_id, chunk_id,
                        blake3_hash, encrypted, deleted, updated_at
                 FROM transcript_remote_objects
                 ORDER BY destination_id ASC, remote_key ASC",
            )?;
            let rows = stmt.query_map([], map_transcript_remote_object_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::TranscriptRemoteObject(row?));
                cnt += 1;
            }
            table_counts.insert("transcript_remote_objects".into(), cnt);
        }

        // 16. dream_runs
        {
            let mut stmt = conn.prepare(
                "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                        sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                        started_at, completed_at
                 FROM dream_runs ORDER BY run_id ASC")?;
            let rows = stmt.query_map([], map_dream_run_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::DreamRun(row?));
                cnt += 1;
            }
            table_counts.insert("dream_runs".into(), cnt);
        }

        // 17. daily_notes
        {
            let mut stmt = conn.prepare(
                "SELECT date, scope_id, headline, summary, user_notes,
                        highlights_json, tags_json, revision, hlc_sort, updated_at
                 FROM daily_notes ORDER BY date ASC")?;
            let rows = stmt.query_map([], map_daily_note_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                core_records.push(SnapshotRecord::DailyNote(row?));
                cnt += 1;
            }
            table_counts.insert("daily_notes".into(), cnt);
        }

        // 18. workstream_refs -> deterministic 8 hash buckets by workstream_id
        let mut ref_buckets: Vec<Vec<SnapshotRecord>> =
            (0..REFS_BUCKET_COUNT).map(|_| Vec::new()).collect();
        {
            let mut stmt = conn.prepare(
                "SELECT id, workstream_id, name, description, kind, content_md,
                        metadata_json, hlc_sort, created_at, updated_at
                 FROM workstream_refs ORDER BY workstream_id ASC, name ASC")?;
            let rows = stmt.query_map([], map_workstream_ref_snap_row)?;
            let mut cnt = 0u64;
            for row in rows {
                let item = row?;
                if ws_ids.contains(&item.workstream_id) {
                    let b = refs_bucket_for_workstream(&item.workstream_id) as usize;
                    ref_buckets[b].push(SnapshotRecord::WorkstreamRef(item));
                    cnt += 1;
                }
            }
            table_counts.insert("workstream_refs".into(), cnt);
        }

        let mut chunks = Vec::new();
        write_record_chunks(
            store_dir,
            "core",
            None,
            &core_records,
            chunk_limit,
            &mut chunks)?;
        for (bucket_idx, records) in ref_buckets.into_iter().enumerate() {
            if !records.is_empty() {
                write_record_chunks(
                    store_dir,
                    "refs",
                    Some(bucket_idx as u8),
                    &records,
                    chunk_limit,
                    &mut chunks)?;
            }
        }

        let now = now_utc_rfc3339();
        let compact_ts: String = now
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(14)
            .collect();
        let snapshot_id = format!("snap-{}-{}", compact_ts, new_ulid().to_ascii_lowercase());
        let manifest = SnapshotManifest {
            snapshot_id: snapshot_id.clone(),
            format_v: SNAPSHOT_FORMAT_VERSION,
            created_at: now,
            max_hlc,
            covered_frontier,
            chunks,
            table_counts,
        };

        atomic_write_json(&Self::manifest_path(store_dir, &snapshot_id), &manifest)?;
        Ok(manifest)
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
        let raw_m = fs::read_to_string(&m_path).context("read local snapshot manifest")?;
        let manifest: SnapshotManifest =
            serde_json::from_str(&raw_m).context("parse local snapshot manifest")?;
        if manifest.format_v > SNAPSHOT_FORMAT_VERSION {
            return Err(anyhow!(
                "local snapshot format_v {} is newer than supported {}",
                manifest.format_v,
                SNAPSHOT_FORMAT_VERSION
            ));
        }
        Ok(Some(manifest))
    }

    /// Garbage-collect superseded local snapshot manifests and unreferenced local chunk files,
    /// returning `(removed_count, unlink_warnings)` and refusing to delete anything if the target
    /// `keep_snapshot_id` manifest is missing.
    pub fn gc_old_local_snapshots_with_warnings(
        store_dir: &Path,
        keep_snapshot_id: &str,
    ) -> Result<(usize, Vec<String>)> {
        let m_dir = Self::manifests_dir(store_dir);
        let c_dir = Self::chunks_dir(store_dir);
        if !m_dir.exists() && !c_dir.exists() {
            return Ok((0, Vec::new()));
        }
        let keep_path = Self::manifest_path(store_dir, keep_snapshot_id);
        if !keep_path.exists() {
            return Err(anyhow!(
                "refusing to GC local snapshots: target manifest '{}' does not exist",
                keep_snapshot_id
            ));
        }
        let raw = fs::read_to_string(&keep_path).context("read keep snapshot manifest")?;
        let m: SnapshotManifest =
            serde_json::from_str(&raw).context("parse keep snapshot manifest")?;
        let referenced_hashes: HashSet<String> =
            m.chunks.into_iter().map(|ch| ch.blake3_hash).collect();

        let mut removed = 0usize;
        let mut warnings = Vec::new();
        let keep_fname = format!("{}.json", keep_snapshot_id);
        for entry in fs::read_dir(&m_dir)? {
            let p = entry?.path();
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if fname.ends_with(".json") && fname != keep_fname {
                match fs::remove_file(&p) {
                    Ok(()) => removed += 1,
                    Err(err) => {
                        let msg = format!("failed to remove old snapshot manifest {}: {}", fname, err);
                        tracing::warn!("{}", msg);
                        warnings.push(msg);
                    }
                }
            }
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
                        match fs::remove_file(&p) {
                            Ok(()) => removed += 1,
                            Err(err) => {
                                let msg = format!("failed to remove unreferenced snapshot chunk {}: {}", fname, err);
                                tracing::warn!("{}", msg);
                                warnings.push(msg);
                            }
                        }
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
        let total_rows =
            restore_snapshot_chunks_in_tx(tx, store_dir, data_store_dir, manifest, false)?;
        let frontier_json = serde_json::to_string(&manifest.covered_frontier)?;
        tx.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('covered_frontier', ?1)",
            [&frontier_json])?;
        tx.execute(
            "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('latest_snapshot_id', ?1)",
            [&manifest.snapshot_id])?;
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
        restore_snapshot_chunks_in_tx(tx, store_dir, data_store_dir, manifest, true)
    }
}

fn restore_snapshot_chunks_in_tx(
    tx: &Transaction<'_>,
    store_dir: &Path,
    data_store_dir: Option<&Path>,
    manifest: &SnapshotManifest,
    merge_lww: bool,
) -> Result<usize> {
    let mut ordered_chunks = manifest.chunks.clone();
    ordered_chunks.sort_by(|a, b| {
        let a_rank = u8::from(a.kind != "core");
        let b_rank = u8::from(b.kind != "core");
        (a_rank, a.bucket, a.seq).cmp(&(b_rank, b.bucket, b.seq))
    });

    let mut total_rows = 0usize;
    let mut ws_fts_ids = Vec::new();
    let mut ref_fts_keys = Vec::new();
    let mut mem_fts_ids = Vec::new();
    let mut lrn_fts_ids = Vec::new();
    let mut turn_fts_ids = HashSet::new();
    let mut purged_sessions = HashSet::new();
    let mut ws_id_remap: HashMap<String, String> = HashMap::new();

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
        let raw = zstd::decode_all(&compressed[..]).context("decompress snapshot chunk")?;
        let text = String::from_utf8(raw)?;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let rec: SnapshotRecord = serde_json::from_str(line)?;
            if apply_snapshot_record(
                tx,
                rec,
                data_store_dir,
                merge_lww,
                &mut ws_id_remap,
                &mut ws_fts_ids,
                &mut ref_fts_keys,
                &mut mem_fts_ids,
                &mut lrn_fts_ids,
                &mut turn_fts_ids,
                &mut purged_sessions,
            )? {
                total_rows += 1;
            }
        }
    }

    for id in ws_fts_ids {
        reindex_workstream_fts(tx, &id)?;
    }
    for (ws_id, name) in ref_fts_keys {
        reindex_workstream_ref_fts(tx, &ws_id, &name)?;
    }
    for id in mem_fts_ids {
        reindex_memory_fts(tx, &id)?;
    }
    for id in lrn_fts_ids {
        reindex_learning_fts(tx, &id)?;
    }
    for id in turn_fts_ids {
        reindex_transcript_turn_fts(tx, &id)?;
    }
    Ok(total_rows)
}

fn query_opt_str(
    tx: &Transaction<'_>,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Option<String>> {
    Ok(tx.query_row(sql, params, |row| row.get(0)).optional()?)
}

fn query_opt_pair(
    tx: &Transaction<'_>,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Option<(String, String)>> {
    let res = tx.query_row(sql, params, |row| Ok((row.get(0)?, row.get(1)?)));
    Ok(res.optional()?)
}

fn query_session_purged(tx: &Transaction<'_>, session_id: &str) -> Result<bool> {
    let res = tx.query_row(
        "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, i64>(0),
    );
    Ok(res.optional()?.unwrap_or(0) != 0)
}

fn write_record_chunks(
    store_dir: &Path,
    kind: &str,
    bucket: Option<u8>,
    records: &[SnapshotRecord],
    max_raw_bytes: usize,
    out_meta: &mut Vec<SnapshotChunkMeta>,
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut seq = 0u32;
    let mut buf = String::new();
    let mut count = 0u64;

    for rec in records {
        let line = serde_json::to_string(rec)?;
        if !buf.is_empty() && buf.len() + line.len() + 1 > max_raw_bytes {
            flush_single_chunk(store_dir, kind, bucket, seq, &buf, count, out_meta)?;
            seq += 1;
            buf.clear();
            count = 0;
        }
        buf.push_str(&line);
        buf.push('\n');
        count += 1;
    }
    flush_single_chunk(store_dir, kind, bucket, seq, &buf, count, out_meta)?;
    Ok(())
}

fn flush_single_chunk(
    store_dir: &Path,
    kind: &str,
    bucket: Option<u8>,
    seq: u32,
    raw_jsonl: &str,
    row_count: u64,
    out_meta: &mut Vec<SnapshotChunkMeta>,
) -> Result<()> {
    let raw_bytes = raw_jsonl.as_bytes();
    let compressed = zstd::encode_all(raw_bytes, 3).context("zstd compress snapshot chunk")?;
    let blake3_hash = blake3::hash(&compressed).to_hex().to_string();
    let target = SnapshotManager::chunk_path(store_dir, &blake3_hash);
    if !SnapshotManager::has_valid_local_chunk(store_dir, &blake3_hash) {
        atomic_write_bytes(&target, &compressed)?;
    }
    out_meta.push(SnapshotChunkMeta {
        kind: kind.to_string(),
        bucket,
        seq,
        blake3_hash,
        raw_bytes: raw_bytes.len() as u64,
        compressed_bytes: compressed.len() as u64,
        row_count,
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_snapshot_record(
    tx: &Transaction<'_>,
    rec: SnapshotRecord,
    data_store_dir: Option<&Path>,
    merge_lww: bool,
    ws_id_remap: &mut HashMap<String, String>,
    ws_fts_ids: &mut Vec<String>,
    ref_fts_keys: &mut Vec<(String, String)>,
    mem_fts_ids: &mut Vec<String>,
    lrn_fts_ids: &mut Vec<String>,
    turn_fts_ids: &mut HashSet<String>,
    purged_sessions: &mut HashSet<String>,
) -> Result<bool> {
    match rec {
        SnapshotRecord::Workstream(mut r) => {
            if merge_lww {
                if let Some((cur_id, cur_hlc)) = query_opt_pair(
                    tx,
                    "SELECT id, hlc_sort FROM workstreams WHERE id = ?1 OR slug = ?2 LIMIT 1",
                    &[&r.id, &r.slug],
                )? {
                    if cur_id != r.id {
                        ws_id_remap.insert(r.id.clone(), cur_id.clone());
                        r.id = cur_id;
                    }
                    if cur_hlc > r.hlc_sort {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT INTO workstreams(
                    id, scope_id, slug, title, status, goal, current_state, cautions_json,
                    decisions_json, blockers_json, open_questions_json, next_steps_json,
                    touched_files_json, provenance_json, repo_refs_json, canvas_layout_json,
                    revision, hlc_sort, created_at, updated_at, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
                 ON CONFLICT(id) DO UPDATE SET
                    scope_id = excluded.scope_id,
                    slug = excluded.slug,
                    title = excluded.title,
                    status = excluded.status,
                    goal = excluded.goal,
                    current_state = excluded.current_state,
                    cautions_json = excluded.cautions_json,
                    decisions_json = excluded.decisions_json,
                    blockers_json = excluded.blockers_json,
                    open_questions_json = excluded.open_questions_json,
                    next_steps_json = excluded.next_steps_json,
                    touched_files_json = excluded.touched_files_json,
                    provenance_json = excluded.provenance_json,
                    repo_refs_json = excluded.repo_refs_json,
                    canvas_layout_json = excluded.canvas_layout_json,
                    revision = excluded.revision,
                    hlc_sort = excluded.hlc_sort,
                    created_at = excluded.created_at,
                    updated_at = excluded.updated_at,
                    deleted = excluded.deleted",
                params![
                    r.id, r.scope_id, r.slug, r.title, r.status, r.goal, r.current_state, r.cautions_json,
                    r.decisions_json, r.blockers_json, r.open_questions_json, r.next_steps_json,
                    r.touched_files_json, r.provenance_json, r.repo_refs_json, r.canvas_layout_json,
                    r.revision, r.hlc_sort, r.created_at, r.updated_at, r.deleted])?;
            if r.deleted == 0 || merge_lww {
                ws_fts_ids.push(r.id);
            }
        }
        SnapshotRecord::WorkstreamRef(mut r) => {
            if merge_lww {
                if let Some(mapped) = ws_id_remap.get(&r.workstream_id) {
                    r.workstream_id = mapped.clone();
                }
                let q = tx.query_row(
                    "SELECT id, hlc_sort, updated_at FROM workstream_refs WHERE id = ?1 OR (workstream_id = ?2 AND name = ?3) LIMIT 1",
                    params![&r.id, &r.workstream_id, &r.name],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
                );
                if let Some((cur_id, cur_hlc, cur_upd)) = q.optional()? {
                    if (cur_hlc.as_str(), cur_upd.as_str()) > (r.hlc_sort.as_str(), r.updated_at.as_str()) {
                        return Ok(false);
                    }
                    r.id = cur_id;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO workstream_refs(
                    id, workstream_id, name, description, kind, content_md,
                    metadata_json, hlc_sort, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md,
                    r.metadata_json, r.hlc_sort, r.created_at, r.updated_at])?;
            ref_fts_keys.push((r.workstream_id, r.name));
        }
        SnapshotRecord::Todo(r) => {
            if merge_lww
                && query_opt_str(tx, "SELECT hlc_sort FROM todos WHERE id = ?1 LIMIT 1", &[&r.id])?
                    .is_some_and(|cur| cur > r.hlc_sort)
            {
                return Ok(false);
            }
            let clean_att = sanitize_todo_attachments_json(&r.attachments_json);
            tx.execute(
                "INSERT OR REPLACE INTO todos(
                    id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, hlc_sort,
                    created_at, updated_at, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    r.id, r.scope_id, r.workstream_id, r.title, r.description, r.status,
                    r.priority, r.due_at, r.source, r.blocker_reason, r.tags_json, clean_att,
                    r.revision, r.hlc_sort, r.created_at, r.updated_at, r.deleted])?;
        }
        SnapshotRecord::Memory(mut r) => {
            if merge_lww {
                r.id = crate::apply::resolve_memory_canonical_id(tx, &r.id)?;
                if let Some((cur_id, cur_hlc)) = query_opt_pair(
                    tx,
                    "SELECT id, hlc_sort FROM memories WHERE id = ?1 OR key = ?2 LIMIT 1",
                    &[&r.id, &r.key],
                )? {
                    let canon = crate::apply::converge_memory_id(tx, &cur_id, &r.id)?;
                    r.id = canon;
                    if cur_hlc > r.hlc_sort {
                        mem_fts_ids.push(r.id);
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO memories(
                    id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, body_base_op_id, conflict_branches_json, revision,
                    hlc_sort, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
                params![
                    r.id, r.scope_id, r.key, r.name, r.title, r.layer, r.status, r.is_init,
                    r.freshness_profile, r.description, r.body, r.pattern_key, r.component,
                    r.kind, r.stage, r.actionability, r.recurrence_count, r.last_updated_at,
                    r.last_confirmed_at, r.verification_status, r.provenance_json,
                    r.body_base_op_id, r.conflict_branches_json, r.revision, r.hlc_sort, r.deleted])?;
            if r.deleted == 0 || merge_lww {
                mem_fts_ids.push(r.id);
            }
        }
        SnapshotRecord::MemoryIdAlias(r) => {
            tx.execute(
                "INSERT OR IGNORE INTO memory_id_aliases(alias_id, canonical_id) VALUES (?1, ?2)",
                params![r.alias_id, r.canonical_id],
            )?;
        }
        SnapshotRecord::MemoryEdge(mut r) => {
            if merge_lww {
                r.src_id = crate::apply::resolve_memory_canonical_id(tx, &r.src_id)?;
                r.dst_id = crate::apply::resolve_memory_canonical_id(tx, &r.dst_id)?;
                if query_opt_str(
                    tx,
                    "SELECT last_hlc FROM memory_edges WHERE src_id = ?1 AND kind = ?2 AND dst_id = ?3",
                    &[&r.src_id, &r.kind, &r.dst_id],
                )?
                .is_some_and(|cur| cur > r.last_hlc)
                {
                    return Ok(false);
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![r.src_id, r.kind, r.dst_id, r.last_hlc, r.deleted])?;
        }
        SnapshotRecord::MemorySetItem(mut r) => {
            if merge_lww {
                r.memory_id = crate::apply::resolve_memory_canonical_id(tx, &r.memory_id)?;
                if query_opt_str(
                    tx,
                    "SELECT last_hlc FROM memory_set_items WHERE memory_id = ?1 AND field = ?2 AND value = ?3",
                    &[&r.memory_id, &r.field, &r.value],
                )?
                .is_some_and(|cur| cur > r.last_hlc)
                {
                    return Ok(false);
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![r.memory_id, r.field, r.value, r.last_hlc, r.deleted])?;
        }
        SnapshotRecord::MemoryActivation(r) => {
            if merge_lww {
                if let Some((cur_touched, cur_ref)) = query_opt_pair(
                    tx,
                    "SELECT last_touched_at, ref_ts FROM memory_activation_stats WHERE memory_key = ?1",
                    &[&r.memory_key],
                )? {
                    if (cur_touched.as_str(), cur_ref.as_str()) > (r.last_touched_at.as_str(), r.ref_ts.as_str()) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO memory_activation_stats(
                    memory_key, citation_days, last_cited_day, cited_days_mask,
                    fast_energy, slow_energy, ref_ts, last_touched_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    r.memory_key, r.citation_days, r.last_cited_day, r.cited_days_mask,
                    r.fast_energy, r.slow_energy, r.ref_ts, r.last_touched_at])?;
        }
        SnapshotRecord::Learning(mut r) => {
            if merge_lww {
                let q = tx.query_row(
                    "SELECT id, status, timestamp FROM learnings WHERE id = ?1 OR (?2 IS NOT NULL AND external_dl_id = ?2) LIMIT 1",
                    params![&r.id, &r.external_dl_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
                );
                if let Some((cur_id, cur_status, cur_ts)) = q.optional()? {
                    let cur_rank = u8::from(cur_status != "inbox");
                    let inc_rank = u8::from(r.status != "inbox");
                    if (cur_rank, cur_ts.as_str()) > (inc_rank, r.timestamp.as_str()) {
                        return Ok(false);
                    }
                    r.id = cur_id;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO learnings(
                    id, scope_id, external_dl_id, timestamp, source_workstream_id,
                    source_slug, source_sections, learning_type, pattern_key, summary,
                    details, why_reusable, suggested_targets_json, related_files_json,
                    see_also, status, promoted_memory_ids_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    r.id, r.scope_id, r.external_dl_id, r.timestamp, r.source_workstream_id,
                    r.source_slug, r.source_sections, r.learning_type, r.pattern_key, r.summary,
                    r.details, r.why_reusable, r.suggested_targets_json, r.related_files_json,
                    r.see_also, r.status, r.promoted_memory_ids_json])?;
            lrn_fts_ids.push(r.id);
        }
        SnapshotRecord::TimelineEvent(r) => {
            tx.execute(
                "INSERT OR IGNORE INTO timeline_events(
                    id, scope_id, timestamp, workstream_id, todo_id, kind, summary,
                    details, files_json, commit_sha, metadata_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    r.id, r.scope_id, r.timestamp, r.workstream_id, r.todo_id, r.kind,
                    r.summary, r.details, r.files_json, r.commit_sha, r.metadata_json])?;
        }
        SnapshotRecord::Asset(r) => {
            if merge_lww
                && query_opt_str(
                    tx,
                    "SELECT updated_at FROM assets WHERE id = ?1 OR uri = ?2 LIMIT 1",
                    &[&r.id, &r.uri],
                )?
                .is_some_and(|cur| cur > r.updated_at)
            {
                return Ok(false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO assets(
                    id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size,
                    object_count, etag, schema_json, descriptor_json, current_version,
                    tags_json, derived_from_json, provenance_json, verification_status,
                    revision, created_at, updated_at, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
                params![
                    r.id, r.scope_id, r.uri, r.title, r.description, r.kind, r.storage_mode,
                    r.source_url, r.mount_name, r.remote_prefix, r.local_blob_sha256,
                    r.mime_type, r.byte_size, r.object_count, r.etag, r.schema_json,
                    r.descriptor_json, r.current_version, r.tags_json, r.derived_from_json,
                    r.provenance_json, r.verification_status, r.revision, r.created_at,
                    r.updated_at, r.deleted])?;
        }
        SnapshotRecord::Recipe(r) => {
            if merge_lww {
                let q = tx.query_row(
                    "SELECT updated_at, version, id FROM recipes WHERE id = ?1 OR uri = ?2 LIMIT 1",
                    params![&r.id, &r.uri],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
                );
                if let Some((cur_upd, cur_ver, cur_id)) = q.optional()? {
                    if (cur_upd.as_str(), cur_ver, cur_id.as_str()) > (r.updated_at.as_str(), r.version, r.id.as_str()) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO recipes(
                    id, scope_id, uri, title, description, tier, version, body,
                    input_assets_json, output_asset, assertions_json, last_run_at,
                    last_run_status, provenance_json, verification_status, revision,
                    updated_at, deleted
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, 'never', ?12, ?13, ?14, ?15, ?16)",
                params![
                    r.id, r.scope_id, r.uri, r.title, r.description, r.tier, r.version,
                    r.body, r.input_assets_json, r.output_asset, r.assertions_json,
                    r.provenance_json, r.verification_status, r.revision, r.updated_at, r.deleted])?;
        }
        SnapshotRecord::EvalCase(r) => {
            if merge_lww {
                if let Some((cur_hlc, cur_upd)) = query_opt_pair(
                    tx,
                    "SELECT hlc_sort, updated_at FROM eval_cases WHERE id = ?1 OR case_id = ?2 LIMIT 1",
                    &[&r.id, &r.case_id],
                )? {
                    if (cur_hlc.as_str(), cur_upd.as_str()) > (r.hlc_sort.as_str(), r.updated_at.as_str()) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO eval_cases(
                    id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json,
                    evidence_json, diagnostics_json, tags_json, hlc_sort, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    r.id, r.scope_id, r.case_id, r.suite, r.case_type, r.status,
                    r.description, r.question, r.active_answer_id, r.current_answer_json,
                    r.answer_history_json, r.evidence_json, r.diagnostics_json, r.tags_json,
                    r.hlc_sort, r.updated_at])?;
        }
        SnapshotRecord::EvalRun(r) => {
            tx.execute(
                "INSERT OR IGNORE INTO eval_runs(
                    run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    r.run_id, r.case_id, r.scope_id, r.verdict, r.trace_id, r.summary_json, r.ran_at])?;
        }
        SnapshotRecord::RecallTrace(r) => {
            if merge_lww {
                if let Some((cur_outcome, cur_upd)) = query_opt_pair(
                    tx,
                    "SELECT outcome, updated_at FROM recall_traces WHERE trace_id = ?1",
                    &[&r.trace_id],
                )? {
                    let cur_rank = u8::from(cur_outcome != "pending");
                    let inc_rank = u8::from(r.outcome != "pending");
                    if (cur_rank, cur_upd.as_str()) > (inc_rank, r.updated_at.as_str()) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO recall_traces(
                    trace_id, session_id, question, steps_json, outcome, notes,
                    missing_target, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    r.trace_id, r.session_id, r.question, r.steps_json, r.outcome,
                    r.notes, r.missing_target, r.created_at, r.updated_at])?;
        }
        SnapshotRecord::ReflectionProposal(r) => {
            if merge_lww {
                if let Some((cur_status, cur_resolved)) = query_opt_pair(
                    tx,
                    "SELECT status, COALESCE(resolved_at, created_at) FROM reflection_proposals WHERE id = ?1",
                    &[&r.id],
                )? {
                    let cur_rank = u8::from(cur_status != "pending");
                    let inc_rank = u8::from(r.status != "pending");
                    let inc_ts = r.resolved_at.as_deref().unwrap_or(r.created_at.as_str());
                    if (cur_rank, cur_resolved.as_str()) > (inc_rank, inc_ts) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO reflection_proposals(
                    id, scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    r.id, r.scope_id, r.kind, r.status, r.title, r.rationale,
                    r.target_memory_key, r.payload_json, r.source_trace_ids_json,
                    r.source_learning_ids_json, r.source_turn_refs_json, r.dream_run_id,
                    r.created_at, r.resolved_at])?;
        }
        SnapshotRecord::TranscriptSession(r) => {
            tx.execute(
                "INSERT INTO transcript_sessions(
                    session_id, scope_id, host, cwd, repo_root, workstream_id,
                    turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                    first_ts, last_ts, purged
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(session_id) DO UPDATE SET
                    host = CASE WHEN transcript_sessions.host != '' THEN transcript_sessions.host ELSE excluded.host END,
                    cwd = CASE WHEN transcript_sessions.cwd != '' THEN transcript_sessions.cwd ELSE excluded.cwd END,
                    repo_root = CASE WHEN transcript_sessions.repo_root != '' THEN transcript_sessions.repo_root ELSE excluded.repo_root END,
                    workstream_id = COALESCE(transcript_sessions.workstream_id, excluded.workstream_id),
                    purged = MAX(transcript_sessions.purged, excluded.purged),
                    dreamed_up_to_turn = MAX(transcript_sessions.dreamed_up_to_turn, excluded.dreamed_up_to_turn),
                    turn_count = CASE WHEN MAX(transcript_sessions.purged, excluded.purged) != 0 THEN 0 ELSE MAX(transcript_sessions.turn_count, excluded.turn_count) END,
                    user_turn_count = CASE WHEN MAX(transcript_sessions.purged, excluded.purged) != 0 THEN 0 ELSE MAX(transcript_sessions.user_turn_count, excluded.user_turn_count) END,
                    signal_count = CASE WHEN MAX(transcript_sessions.purged, excluded.purged) != 0 THEN 0 ELSE MAX(transcript_sessions.signal_count, excluded.signal_count) END,
                    first_ts = CASE
                        WHEN transcript_sessions.first_ts = '' THEN excluded.first_ts
                        WHEN excluded.first_ts = '' THEN transcript_sessions.first_ts
                        WHEN excluded.first_ts < transcript_sessions.first_ts THEN excluded.first_ts
                        ELSE transcript_sessions.first_ts
                    END,
                    last_ts = CASE
                        WHEN excluded.last_ts > transcript_sessions.last_ts THEN excluded.last_ts
                        ELSE transcript_sessions.last_ts
                    END",
                params![
                    r.session_id, r.scope_id, r.host, r.cwd, r.repo_root, r.workstream_id,
                    r.turn_count, r.user_turn_count, r.signal_count, r.dreamed_up_to_turn,
                    r.first_ts, r.last_ts, r.purged])?;
            if r.purged != 0 {
                purged_sessions.insert(r.session_id.clone());
                tx.execute("DELETE FROM transcript_turns_fts WHERE session_id = ?1", [&r.session_id])?;
                tx.execute("DELETE FROM transcript_turns WHERE session_id = ?1", [&r.session_id])?;
                tx.execute("DELETE FROM transcript_chunks WHERE session_id = ?1", [&r.session_id])?;
            }
        }
        SnapshotRecord::TranscriptChunk(r) => {
            if purged_sessions.contains(&r.session_id) || query_session_purged(tx, &r.session_id)? {
                return Ok(false);
            }
            let mut indexed_local = 0i64;
            if let Some(blob_path) = data_store_dir
                .and_then(|root| crate::apply::safe_transcript_blob_path(root, &r.blob_rel_path))
                .filter(|p| p.is_file())
            {
                let compressed = fs::read(&blob_path).context("read transcript chunk")?;
                for tid in index_transcript_chunk_bytes(tx, &compressed, &r.blake3_hash)? {
                    turn_fts_ids.insert(tid);
                }
                indexed_local = 1;
            }
            tx.execute(
                "INSERT OR IGNORE INTO transcript_chunks(
                    chunk_id, session_id, blob_rel_path, blake3_hash,
                    start_turn_index, end_turn_index, turn_count, indexed_local, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    r.chunk_id, r.session_id, r.blob_rel_path, r.blake3_hash,
                    r.start_turn_index, r.end_turn_index, r.turn_count, indexed_local,
                    r.created_at])?;
        }
        SnapshotRecord::TranscriptRemoteObject(r) => {
            tx.execute(
                "INSERT INTO transcript_remote_objects(
                    destination_id, remote_key, session_id, chunk_id,
                    blake3_hash, encrypted, deleted, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(destination_id, remote_key) DO UPDATE SET
                    session_id = CASE WHEN excluded.session_id != '' THEN excluded.session_id ELSE transcript_remote_objects.session_id END,
                    chunk_id = CASE WHEN excluded.chunk_id != '' THEN excluded.chunk_id ELSE transcript_remote_objects.chunk_id END,
                    blake3_hash = CASE WHEN excluded.blake3_hash != '' THEN excluded.blake3_hash ELSE transcript_remote_objects.blake3_hash END,
                    encrypted = MAX(transcript_remote_objects.encrypted, excluded.encrypted),
                    deleted = MAX(transcript_remote_objects.deleted, excluded.deleted),
                    updated_at = MAX(transcript_remote_objects.updated_at, excluded.updated_at)",
                params![
                    r.destination_id,
                    r.remote_key,
                    r.session_id,
                    r.chunk_id,
                    r.blake3_hash,
                    r.encrypted,
                    r.deleted,
                    r.updated_at,
                ],
            )?;
        }
        SnapshotRecord::DreamRun(r) => {
            if merge_lww {
                if let Some((cur_status, cur_ts)) = query_opt_pair(
                    tx,
                    "SELECT status, COALESCE(completed_at, started_at) FROM dream_runs WHERE run_id = ?1",
                    &[&r.run_id],
                )? {
                    let cur_rank = u8::from(cur_status != "running");
                    let inc_rank = u8::from(r.status != "running");
                    let inc_ts = r.completed_at.as_deref().unwrap_or(r.started_at.as_str());
                    if (cur_rank, cur_ts.as_str()) > (inc_rank, inc_ts) {
                        return Ok(false);
                    }
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO dream_runs(
                    run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    r.run_id, r.scope_id, r.mode, r.status, r.executor, r.lease_expires_at,
                    r.sessions_covered_json, r.session_watermarks_json, r.turns_scanned, r.proposals_created, r.notes,
                    r.started_at, r.completed_at])?;
        }
        SnapshotRecord::DailyNote(r) => {
            if merge_lww
                && query_opt_str(tx, "SELECT hlc_sort FROM daily_notes WHERE date = ?1 LIMIT 1", &[&r.date])?
                    .is_some_and(|cur| cur > r.hlc_sort)
            {
                return Ok(false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO daily_notes(
                    date, scope_id, headline, summary, user_notes,
                    highlights_json, tags_json, revision, hlc_sort, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    r.date, r.scope_id, r.headline, r.summary, r.user_notes,
                    r.highlights_json, r.tags_json, r.revision, r.hlc_sort, r.updated_at])?;
        }
    }
    Ok(true)
}

fn map_workstream_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamSnapRow> {
    Ok(WorkstreamSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        goal: r.get(5)?,
        current_state: r.get(6)?,
        decisions_json: r.get(7)?,
        blockers_json: r.get(8)?,
        open_questions_json: r.get(9)?,
        next_steps_json: r.get(10)?,
        touched_files_json: r.get(11)?,
        provenance_json: r.get(12)?,
        repo_refs_json: r.get(13)?,
        canvas_layout_json: r.get(14)?,
        revision: r.get(15)?,
        hlc_sort: r.get(16)?,
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
        deleted: r.get(19)?,
        cautions_json: r.get(20)?,
    })
}

fn map_todo_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TodoSnapRow> {
    let raw_att: String = r.get(11)?;
    Ok(TodoSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        workstream_id: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        status: r.get(5)?,
        priority: r.get(6)?,
        due_at: r.get(7)?,
        source: r.get(8)?,
        blocker_reason: r.get(9)?,
        tags_json: r.get(10)?,
        attachments_json: sanitize_todo_attachments_json(&raw_att),
        revision: r.get(12)?,
        hlc_sort: r.get(13)?,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
        deleted: r.get(16)?,
    })
}

fn map_memory_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemorySnapRow> {
    Ok(MemorySnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        key: r.get(2)?,
        name: r.get(3)?,
        title: r.get(4)?,
        layer: r.get(5)?,
        status: r.get(6)?,
        is_init: r.get(7)?,
        freshness_profile: r.get(8)?,
        description: r.get(9)?,
        body: r.get(10)?,
        pattern_key: r.get(11)?,
        component: r.get(12)?,
        kind: r.get(13)?,
        stage: r.get(14)?,
        actionability: r.get(15)?,
        recurrence_count: r.get(16)?,
        last_updated_at: r.get(17)?,
        last_confirmed_at: r.get(18)?,
        verification_status: r.get(19)?,
        provenance_json: r.get(20)?,
        body_base_op_id: r.get(21)?,
        conflict_branches_json: r.get(22)?,
        revision: r.get(23)?,
        hlc_sort: r.get(24)?,
        deleted: r.get(25)?,
    })
}

fn map_memory_id_alias_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryIdAliasSnapRow> {
    Ok(MemoryIdAliasSnapRow {
        alias_id: r.get(0)?,
        canonical_id: r.get(1)?,
    })
}

fn map_memory_edge_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEdgeSnapRow> {
    Ok(MemoryEdgeSnapRow {
        src_id: r.get(0)?,
        kind: r.get(1)?,
        dst_id: r.get(2)?,
        last_hlc: r.get(3)?,
        deleted: r.get(4)?,
    })
}

fn map_memory_set_item_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemorySetItemSnapRow> {
    Ok(MemorySetItemSnapRow {
        memory_id: r.get(0)?,
        field: r.get(1)?,
        value: r.get(2)?,
        last_hlc: r.get(3)?,
        deleted: r.get(4)?,
    })
}

fn map_memory_activation_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryActivationSnapRow> {
    Ok(MemoryActivationSnapRow {
        memory_key: r.get(0)?,
        citation_days: r.get(1)?,
        last_cited_day: r.get(2)?,
        cited_days_mask: r.get(3)?,
        fast_energy: r.get(4)?,
        slow_energy: r.get(5)?,
        ref_ts: r.get(6)?,
        last_touched_at: r.get(7)?,
    })
}

fn map_learning_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearningSnapRow> {
    Ok(LearningSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        external_dl_id: r.get(2)?,
        timestamp: r.get(3)?,
        source_workstream_id: r.get(4)?,
        source_slug: r.get(5)?,
        source_sections: r.get(6)?,
        learning_type: r.get(7)?,
        pattern_key: r.get(8)?,
        summary: r.get(9)?,
        details: r.get(10)?,
        why_reusable: r.get(11)?,
        suggested_targets_json: r.get(12)?,
        related_files_json: r.get(13)?,
        see_also: r.get(14)?,
        status: r.get(15)?,
        promoted_memory_ids_json: r.get(16)?,
    })
}

fn map_timeline_event_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineEventSnapRow> {
    Ok(TimelineEventSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        timestamp: r.get(2)?,
        workstream_id: r.get(3)?,
        todo_id: r.get(4)?,
        kind: r.get(5)?,
        summary: r.get(6)?,
        details: r.get(7)?,
        files_json: r.get(8)?,
        commit_sha: r.get(9)?,
        metadata_json: r.get(10)?,
    })
}

fn map_asset_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetSnapRow> {
    Ok(AssetSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        kind: r.get(5)?,
        storage_mode: r.get(6)?,
        source_url: r.get(7)?,
        mount_name: r.get(8)?,
        remote_prefix: r.get(9)?,
        local_blob_sha256: r.get(10)?,
        mime_type: r.get(11)?,
        byte_size: r.get(12)?,
        object_count: r.get(13)?,
        etag: r.get(14)?,
        schema_json: r.get(15)?,
        descriptor_json: r.get(16)?,
        current_version: r.get(17)?,
        tags_json: r.get(18)?,
        derived_from_json: r.get(19)?,
        provenance_json: r.get(20)?,
        verification_status: r.get(21)?,
        revision: r.get(22)?,
        created_at: r.get(23)?,
        updated_at: r.get(24)?,
        deleted: r.get(25)?,
    })
}

fn map_recipe_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecipeSnapRow> {
    Ok(RecipeSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        tier: r.get(5)?,
        version: r.get(6)?,
        body: r.get(7)?,
        input_assets_json: r.get(8)?,
        output_asset: r.get(9)?,
        assertions_json: r.get(10)?,
        provenance_json: r.get(11)?,
        verification_status: r.get(12)?,
        revision: r.get(13)?,
        updated_at: r.get(14)?,
        deleted: r.get(15)?,
    })
}

fn map_eval_run_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalRunSnapRow> {
    Ok(EvalRunSnapRow {
        run_id: r.get(0)?,
        case_id: r.get(1)?,
        scope_id: r.get(2)?,
        verdict: r.get(3)?,
        trace_id: r.get(4)?,
        summary_json: r.get(5)?,
        ran_at: r.get(6)?,
    })
}

fn map_eval_case_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalCaseSnapRow> {
    Ok(EvalCaseSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        case_id: r.get(2)?,
        suite: r.get(3)?,
        case_type: r.get(4)?,
        status: r.get(5)?,
        description: r.get(6)?,
        question: r.get(7)?,
        active_answer_id: r.get(8)?,
        current_answer_json: r.get(9)?,
        answer_history_json: r.get(10)?,
        evidence_json: r.get(11)?,
        diagnostics_json: r.get(12)?,
        tags_json: r.get(13)?,
        hlc_sort: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

fn map_recall_trace_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecallTraceSnapRow> {
    Ok(RecallTraceSnapRow {
        trace_id: r.get(0)?,
        session_id: r.get(1)?,
        question: r.get(2)?,
        steps_json: r.get(3)?,
        outcome: r.get(4)?,
        notes: r.get(5)?,
        missing_target: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn map_reflection_proposal_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ReflectionProposalSnapRow> {
    Ok(ReflectionProposalSnapRow {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        kind: r.get(2)?,
        status: r.get(3)?,
        title: r.get(4)?,
        rationale: r.get(5)?,
        target_memory_key: r.get(6)?,
        payload_json: r.get(7)?,
        source_trace_ids_json: r.get(8)?,
        source_learning_ids_json: r.get(9)?,
        source_turn_refs_json: r.get(10)?,
        dream_run_id: r.get(11)?,
        created_at: r.get(12)?,
        resolved_at: r.get(13)?,
    })
}

fn map_transcript_session_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptSessionSnapRow> {
    Ok(TranscriptSessionSnapRow {
        session_id: r.get(0)?,
        scope_id: r.get(1)?,
        host: r.get(2)?,
        cwd: r.get(3)?,
        repo_root: r.get(4)?,
        workstream_id: r.get(5)?,
        turn_count: r.get(6)?,
        user_turn_count: r.get(7)?,
        signal_count: r.get(8)?,
        dreamed_up_to_turn: r.get(9)?,
        first_ts: r.get(10)?,
        last_ts: r.get(11)?,
        purged: r.get(12)?,
    })
}

fn map_transcript_chunk_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptChunkSnapRow> {
    Ok(TranscriptChunkSnapRow {
        chunk_id: r.get(0)?,
        session_id: r.get(1)?,
        blob_rel_path: r.get(2)?,
        blake3_hash: r.get(3)?,
        start_turn_index: r.get(4)?,
        end_turn_index: r.get(5)?,
        turn_count: r.get(6)?,
        created_at: r.get(7)?,
    })
}

fn map_transcript_remote_object_snap_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptRemoteObjectSnapRow> {
    Ok(TranscriptRemoteObjectSnapRow {
        destination_id: r.get(0)?,
        remote_key: r.get(1)?,
        session_id: r.get(2)?,
        chunk_id: r.get(3)?,
        blake3_hash: r.get(4)?,
        encrypted: r.get(5)?,
        deleted: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn map_dream_run_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DreamRunSnapRow> {
    Ok(DreamRunSnapRow {
        run_id: r.get(0)?,
        scope_id: r.get(1)?,
        mode: r.get(2)?,
        status: r.get(3)?,
        executor: r.get(4)?,
        lease_expires_at: r.get(5)?,
        sessions_covered_json: r.get(6)?,
        session_watermarks_json: r.get(7)?,
        turns_scanned: r.get(8)?,
        proposals_created: r.get(9)?,
        notes: r.get(10)?,
        started_at: r.get(11)?,
        completed_at: r.get(12)?,
    })
}

fn map_daily_note_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DailyNoteSnapRow> {
    Ok(DailyNoteSnapRow {
        date: r.get(0)?,
        scope_id: r.get(1)?,
        headline: r.get(2)?,
        summary: r.get(3)?,
        user_notes: r.get(4)?,
        highlights_json: r.get(5)?,
        tags_json: r.get(6)?,
        revision: r.get(7)?,
        hlc_sort: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn map_workstream_ref_snap_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRefSnapRow> {
    Ok(WorkstreamRefSnapRow {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_md: r.get(5)?,
        metadata_json: r.get(6)?,
        hlc_sort: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}
