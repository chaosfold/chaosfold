pub mod activation;
pub mod apply;
pub mod daily;
pub mod export;
pub mod graph;
pub mod oplog;
pub mod replay_guard;
pub mod replica;
pub mod schema;
pub mod snapshot;
pub mod store;
pub mod tables_db;
pub mod tokenizer;
pub mod transcript_parser;
pub mod vault_import;

pub use export::{export_markdown, export_vault, render_memory_markdown};
pub use vault_import::import_vault;
pub use graph::{GraphNodeSummary, MemoryGraph};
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
    LocalCompactReport, SnapshotChunkMeta, SnapshotManager, SnapshotManifest, SnapshotRestoreReport,
    StagedLocalSnapshot, MAX_RAW_CHUNK_BYTES, SNAPSHOT_FORMAT_VERSION,
};
pub use store::{
    inspect_existing_index_db, is_repo_file_touch, DoctorReport, ExistingIndexState,
    RemoteIngestReport, RevisionCheck, RevisionConflictError, RevisionTarget, Store, StoreLayout,
    TranscriptIngestReport,
};
pub use tables_db::{ColumnDef, SqlQueryResult, TableImportPrecondition, TablesDb};
