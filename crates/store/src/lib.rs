pub mod activation;
mod activation_facts;
pub mod apply;
pub mod capabilities;
pub mod daily;
pub mod dataset;
pub mod export;
pub mod external_vscdb;
pub mod frontier;
pub mod fts_index;
pub mod graph;
pub mod metrics;
pub mod oplog;
pub mod replay_guard;
pub(crate) mod replay_specs;
pub mod replica;
pub mod schema;
pub mod snapshot;
pub mod store;
pub mod telemetry;
pub mod tokenizer;
pub mod transcript_parser;
pub mod vault_import;
pub mod workstream_dag;

pub use apply::{
    encode_causal_base_op_id, encode_metadata_base_op_id,
    conflict_branch_ack_token, extract_asset_conflict_branches, extract_head_publication_id,
    extract_head_publication_id_for_asset, next_version_label_from_asset,
    resolve_requested_conflict_ack_tokens,
};
pub use capabilities::{
    check_oplog_schema_version, check_snapshot_format_version, check_wal_batch_version,
    probe_snapshot_manifest_header, StoreStorageCapabilities, READABLE_OPLOG_SCHEMAS,
    READABLE_SNAPSHOT_FORMATS, READABLE_WAL_BATCH_VERSIONS, WRITABLE_OPLOG_SCHEMAS,
    WRITABLE_SNAPSHOT_FORMATS,
};
pub use export::{export_vault, render_memory_markdown};
pub use external_vscdb::visit_cursor_composer_headers;
pub use frontier::{ClaimedFrontier, CompactionDeferredDueToGapsError, FrontierState};
pub use vault_import::{import_vault, import_vault_with_default_scope};
pub use graph::{GraphIndexes, GraphNodeSummary, MemoryGraph};
pub use metrics::{StoreMetrics, StoreMetricsSnapshot};
pub use oplog::{
    extract_hash_from_seg_name, extract_seq_from_seg_name, LocalSegmentRef, OpLogManager,
};
pub use replay_guard::{
    compute_control_plane_digests, diff_control_plane_state, verify_sqlite_schema_classification,
    ReplayedTableSpec, TableReplayClass, TableStateDigest, DERIVED_FTS_TABLES,
    ENGINE_BOOKKEEPING_TABLES, MACHINE_LOCAL_EPHEMERAL_TABLES, REPLAYED_TABLE_SPECS,
};
pub use replica::ReplicaIdentity;
pub use snapshot::{
    parse_snapshot_manifest_checked, LocalCompactReport, RetentionSummary, SnapshotChunkMeta,
    SnapshotManager, SnapshotManifest, SnapshotRestoreReport, SnapshotWriteStats,
    StagedLocalSnapshot, MAX_RAW_CHUNK_BYTES, SNAPSHOT_FORMAT_VERSION,
};
pub use store::{
    compute_active_views_set_token, compute_eval_case_revision, compute_folder_assets_state_token,
    compute_learning_state_token, compute_linked_todos_state_token, inspect_existing_index_db,
    is_repo_file_touch, learning_state_check, merge_promoted_memory_ids, AssetCandidateInput,
    AssetMutationOutcome, CommitOutcome, DoctorReport, EvalSearchFilter, ExistingIndexState,
    FolderRenameScan, ForkRescueDecision, HydrateChunkOutcome, InstanceLockGuard, LearningFtsRow,
    LearningSearchFilter, MemoryFtsFilter, MonotonicOp, RemoteIngestReport,
    RevisionCheck, RevisionConflictError, RevisionTarget, SearchReadSession, StagedTailBag,
    StagedTailEntry, Store, StoreLayout,
    TranscriptIngestInput, TranscriptIngestReport, TranscriptTurnFtsRow,
    WorkstreamActivityEvidence, WorkstreamFtsRow, WorkstreamRefFtsRow, WorkstreamTimelineStats,
};
pub use telemetry::{
    LocalRecallTraceInput, LocalRecallTraceRecord, TelemetryStats, TraceProvenance,
};
