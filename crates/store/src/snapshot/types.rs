use chrono::{DateTime, Utc};
use kernel_core::hlc::Hlc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotChunkMeta {
    pub kind: String, // "core" | "refs"
    pub bucket: Option<u8>,
    pub seq: u32,
    pub blake3_hash: String,
    pub raw_bytes: u64,
    pub compressed_bytes: u64,
    pub row_count: u64,
    #[serde(default)]
    pub remote_epoch: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin_snapshot_id: String,
}

/// Compact canonical summary of monotonic retention prunes (`entity_tombstones` rows with
/// non-empty `pruned_through_hlc`). Serves as an O(1) equality accelerator in `SnapshotManifest`
/// while exact canonical rows live in bounded snapshot chunks (`P1-02`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RetentionSummary {
    #[serde(default)]
    pub pruned_count: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pruned_digest: String,
}

impl RetentionSummary {
    pub fn from_pruned_map(map: &BTreeMap<(String, String), String>) -> Self {
        if map.is_empty() {
            return Self::default();
        }
        let mut hasher = blake3::Hasher::new();
        for ((kind, id), pruned_hlc) in map {
            hasher.update(&(kind.len() as u32).to_le_bytes());
            hasher.update(kind.as_bytes());
            hasher.update(&(id.len() as u32).to_le_bytes());
            hasher.update(id.as_bytes());
            hasher.update(&(pruned_hlc.len() as u32).to_le_bytes());
            hasher.update(pruned_hlc.as_bytes());
        }
        Self {
            pruned_count: map.len() as u64,
            pruned_digest: hasher.finalize().to_hex().to_string(),
        }
    }

    /// Header-only sound dominance check (`P1-02`): `self` provably dominates `target` without
    /// downloading target's chunks iff `target` has zero prunes or identical canonical digest.
    pub fn dominates_header(&self, target: &Self) -> bool {
        target.pruned_count == 0
            || (self.pruned_count == target.pruned_count
                && self.pruned_digest == target.pruned_digest)
    }

    /// Exact point-wise partial order over loaded monotonic retention suppression maps:
    /// `candidate >= existing` iff every `(kind, id)` pruned in `existing` is pruned at least as
    /// far in `candidate`.
    pub fn exact_map_dominates(
        candidate: &BTreeMap<(String, String), String>,
        existing: &BTreeMap<(String, String), String>,
    ) -> bool {
        existing.iter().all(|(key, req_hlc)| {
            candidate
                .get(key)
                .is_some_and(|have_hlc| have_hlc.as_str() >= req_hlc.as_str())
        })
    }
}

/// Opaque wrapper around `SnapshotManifest.covered_frontier` separating a manifest's
/// *claimed* per-replica sequence ceiling from proven content-addressed segment coverage.
///
/// Serializes identically to `BTreeMap<String, u64>` on the wire (`#[serde(transparent)]`),
/// preserving frozen `SNAPSHOT_FORMAT_VERSION = 4` compatibility while preventing external
/// crates from reading raw map entries as GC or pull-skip proofs (use
/// `FrontierState::is_segment_covered_by_manifest` / `FrontierState::covers_manifest`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ClaimedFrontier(BTreeMap<String, u64>);

impl ClaimedFrontier {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn from_claimed_map(map: BTreeMap<String, u64>) -> Self {
        Self(map)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn replica_count(&self) -> usize {
        self.0.len()
    }

    /// Return the claimed frontier sequence number for `replica_id` (`0` if absent).
    /// ONLY for replica-collision / WAL-floor / merge-base calculations — NEVER for
    /// irreversible GC or pull-skip (use `FrontierState::is_segment_covered_by_manifest`).
    pub fn claimed_seq_for(&self, replica_id: &str) -> u64 {
        self.0.get(replica_id).copied().unwrap_or(0)
    }

    /// True iff this claimed frontier mentions any replica other than `replica_id`.
    pub fn has_other_replica(&self, replica_id: &str) -> bool {
        self.0.keys().any(|rep| rep != replica_id)
    }

    pub(crate) fn as_map(&self) -> &BTreeMap<String, u64> {
        &self.0
    }
}

impl From<BTreeMap<String, u64>> for ClaimedFrontier {
    fn from(map: BTreeMap<String, u64>) -> Self {
        Self(map)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotManifest {
    pub snapshot_id: String,
    pub format_v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cli_version: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hlc: Option<Hlc>,
    #[serde(default)]
    pub covered_frontier: ClaimedFrontier,
    #[serde(default)]
    pub chunks: Vec<SnapshotChunkMeta>,
    #[serde(default)]
    pub table_counts: BTreeMap<String, u64>,
    /// Exact `"{replica_id}/{plain_filename}"` set of sealed segments absorbed into this snapshot.
    /// Every `format_v == 3` snapshot with non-empty `covered_frontier` MUST carry exact
    /// content-addressed segment names.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub covered_segment_names: BTreeSet<String>,
    #[serde(default)]
    pub retention: RetentionSummary,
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

#[derive(Debug, Clone, Default)]
pub struct PruneLearningCandidate {
    pub id: String,
    pub hlc_sort: String,
    pub status: String,
    pub promoted_json: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Default)]
pub struct PruneProposalCandidate {
    pub id: String,
    pub hlc_sort: String,
    pub status: String,
    pub resolved_or_created_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct PrunePlan {
    pub recall_traces: Vec<(String, String)>,
    pub learnings: Vec<PruneLearningCandidate>,
    pub reflection_proposals: Vec<PruneProposalCandidate>,
}

/// RAII lease removing a staged snapshot ID from `in_flight_staged_snapshots` when dropped (`P2-04`).
#[derive(Debug)]
pub(crate) struct StagedSnapshotLease {
    set: Arc<Mutex<HashSet<String>>>,
    snapshot_id: String,
}

impl StagedSnapshotLease {
    pub(crate) fn acquire(set: Arc<Mutex<HashSet<String>>>, snapshot_id: String) -> Arc<Self> {
        set.lock()
            .expect("in-flight staged snapshots mutex poisoned")
            .insert(snapshot_id.clone());
        Arc::new(Self { set, snapshot_id })
    }
}

impl Drop for StagedSnapshotLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.snapshot_id);
        }
    }
}

#[derive(Debug, Clone)]
pub struct StagedLocalSnapshot {
    pub manifest: SnapshotManifest,
    pub base_snapshot_id: Option<String>,
    pub retention_days: u32,
    pub prune_at: DateTime<Utc>,
    pub prune_plan: PrunePlan,
    pub(crate) _lease: Option<Arc<StagedSnapshotLease>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SnapshotRestoreReport {
    pub snapshot_id: String,
    pub chunks_loaded: usize,
    pub rows_loaded: usize,
    pub tail_segments_replayed: usize,
    pub tail_ops_applied: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotWriteStats {
    pub peak_buffered_bytes: usize,
    pub peak_buffered_records: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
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
    #[serde(default)]
    pub winner_op_id: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamIdAliasSnapRow {
    pub alias_id: String,
    pub canonical_id: String,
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
    #[serde(default)]
    pub winner_op_id: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoSnapRow {
    pub id: String,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub raw_scope_id: String,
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
    #[serde(default)]
    pub winner_op_id: String,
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
    #[serde(default)]
    pub raw_scope_id: String,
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
    #[serde(default)]
    pub winner_dot: String,
    #[serde(default)]
    pub meta_hlc_sort: String,
    #[serde(default)]
    pub meta_op_id: String,
    pub revision: String,
    pub hlc_sort: String,
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryContentVersionSnapRow {
    pub memory_id: String,
    pub dot_op_id: String,
    #[serde(default)]
    pub replica_id: String,
    pub hlc_sort: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRetiredDotsBlockSnapRow {
    pub memory_id: String,
    pub dot_op_ids: Vec<String>,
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
    pub winner_op_id: String,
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
    pub winner_op_id: String,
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
pub struct ActivationCitationDaysBlockSnapRow {
    pub raw_target: String,
    pub days_utc: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivationPulseSnapRow {
    pub pulse_id: String,
    pub raw_target: String,
    pub ts_ms: i64,
    pub fast_milli: i64,
    pub slow_milli: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivationTraceTargetSnapRow {
    pub trace_id: String,
    pub raw_target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivationTraceFeedbackSnapRow {
    pub op_id: String,
    pub trace_id: String,
    pub outcome: String,
    pub ts_ms: i64,
}
