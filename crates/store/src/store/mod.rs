mod assets_recipes;
mod cache_sync;
mod commit;
mod compaction;
mod evals_reflect;
mod learnings;
mod memories_todos;
mod monotonic_op;
mod open;
mod revision_cas;
mod row_mappers;
mod search_queries;
mod security;
mod session_delta;
mod session_signals;
mod sessions;
mod shadow_db;
mod transcript_chunk;
mod transcript_ingest;
mod transcripts;
mod workstreams;

pub use crate::apply::AssetMutationOutcome;
pub use assets_recipes::AssetSearchCandidate;
pub use commit::{CommitOutcome, ForkRescueDecision};
pub use revision_cas::{
    compute_active_views_set_token, compute_eval_case_revision, compute_linked_todos_state_token,
    RevisionCheck, RevisionConflictError, RevisionTarget,
};
pub use compaction::DoctorReport;
pub use evals_reflect::eval_case_matches_memory_refs;
pub use learnings::{
    compute_learning_state_token, learning_state_check, merge_promoted_memory_ids,
    InboxLearningSummary,
};
pub use memories_todos::ActivityItem;
pub use monotonic_op::MonotonicOp;
pub use open::{inspect_existing_index_db, ExistingIndexState};
pub(crate) use row_mappers::push_scope_sql;
pub use search_queries::{
    LearningFtsRow, MemoryFtsFilter, SearchReadSession, TranscriptTurnFtsRow, WorkstreamFtsRow,
    WorkstreamRefFtsRow,
};
pub use security::LiveSecurityBundle;
pub use session_delta::LONG_GAP_RESUME_SECS;
pub use sessions::is_repo_file_touch;
pub use transcript_chunk::sanitize_session_dir_name;
pub use transcript_ingest::TranscriptIngestReport;
pub use transcripts::{AtomicTranscriptPurgePlan, HydrateChunkOutcome, TranscriptRemoteObjectRecord};
pub use workstreams::{WorkstreamRefMeta, WorkstreamSummary};

use crate::apply::{
    apply_ops_batch_in_tx_with_store, index_transcript_chunk_bytes, reindex_transcript_turn_fts,
};
use crate::graph::{GraphNodeSummary, MemoryGraph};
use crate::metrics::{ensure_store_dirs, refresh_graph_after_batch, StoreMetrics, StoreMetricsSnapshot};
use crate::oplog::{LocalSegmentRef, OpLogManager};
use crate::replica::{atomic_write_json, load_or_init_replica, mint_replica_id, ReplicaIdentity};
use crate::schema::configure_and_init;
use crate::snapshot::{
    LocalCompactReport, SnapshotManager, SnapshotManifest, SnapshotRestoreReport,
    StagedLocalSnapshot, MAX_RAW_CHUNK_BYTES,
};
use crate::transcript_parser::{parse_transcript_lines, ParseTranscriptInput, TranscriptHostFormat};
use anyhow::{anyhow, Context, Result};
use arc_swap::ArcSwap;
use kernel_core::branding::{
    APP_NAME, DEFAULT_SCOPE_ID, DEFAULT_SPACE_ID, OPLOG_SCHEMA_VERSION, SQLITE_SCHEMA_VERSION,
};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::space::SpacePaths;
use kernel_core::error::CoreError;
use kernel_core::hlc::HlcClock;
use kernel_core::models::{
    now_utc_rfc3339, AssetCandidateRecord, AssetRecord, DreamRun, EdgeKind, EvalCaseRecord,
    HydratedCacheEntry, LearningRecord, MemoryConflictBranch, MemoryEdge, MemoryRecord,
    RecallTraceRecord, RecipeRecord, ReflectionProposal, ScopeSummary, SessionRecord,
    TimelineEvent, Todo, TranscriptChunkSyncRecord, TranscriptSessionSummary, TranscriptTurn,
    Workstream, WorkstreamRef,
};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::redact::SecretGuard;
use kernel_core::scope::{is_non_project_path, ScopeFilter};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone, Copy, Default)]
pub struct AssetCandidateInput<'a> {
    pub path: &'a str,
    pub kind_hint: &'a str,
    pub ext: &'a str,
    pub byte_size: i64,
    pub session_id: &'a str,
    pub cwd: &'a str,
    pub suggested_virtual_path: &'a str,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EvalSearchFilter<'a> {
    pub query: Option<&'a str>,
    pub status: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub source_memory_keys: &'a [String],
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LearningSearchFilter<'a> {
    pub query: Option<&'a str>,
    pub status: Option<&'a str>,
    pub learning_type: Option<&'a str>,
    pub source_slug: Option<&'a str>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct TranscriptIngestInput<'a> {
    pub source_path: &'a Path,
    pub host_hint: &'a str,
    pub session_id_override: Option<&'a str>,
    pub workstream_id: Option<&'a str>,
    pub cwd: &'a str,
    pub repo_root: &'a str,
    pub actor: ActorRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteIngestReport {
    pub segments_ingested: usize,
    pub ops_applied: usize,
    #[serde(default)]
    pub ops_decoded: usize,
    #[serde(default)]
    pub ops_duplicate: usize,
    pub graph_changed: bool,
}

struct WriteState {
    conn: Connection,
    oplog: OpLogManager,
    wal_projection_dirty: bool,
}

#[derive(Debug, Clone)]
pub struct StoreLayout {
    pub space_id: String,
    pub global_home: PathBuf,
    pub memory_dir: PathBuf,
    pub data_dir: PathBuf,
    pub run_dir: PathBuf,
    pub credentials_file: Option<PathBuf>,
}

impl StoreLayout {
    pub fn single(home: &Path) -> Self {
        Self {
            space_id: DEFAULT_SPACE_ID.to_string(),
            global_home: home.to_path_buf(),
            memory_dir: home.to_path_buf(),
            data_dir: home.to_path_buf(),
            run_dir: home.join("run"),
            credentials_file: None,
        }
    }

    pub fn for_space(global_home: &Path, sp: &SpacePaths) -> Self {
        Self {
            space_id: sp.id.clone(),
            global_home: global_home.to_path_buf(),
            memory_dir: sp.memory_dir.clone(),
            data_dir: sp.data_dir.clone(),
            run_dir: global_home.join("run"),
            credentials_file: sp.credentials_file.clone(),
        }
    }
}

pub(super) struct StorageWriterLock {
    pub(super) file: fs::File,
}

impl Drop for StorageWriterLock {
    fn drop(&mut self) {
        // Explicitly release POSIX flock() before closing the fd so a concurrent sibling
        // fork() before exec() cannot keep store.writer.lock held across drop.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

pub struct InstanceLockGuard {
    file: fs::File,
}

impl InstanceLockGuard {
    pub fn new(file: fs::File) -> Self {
        Self { file }
    }
}

impl Drop for InstanceLockGuard {
    fn drop(&mut self) {
        // Explicitly release POSIX flock() before closing the fd so a concurrent sibling
        // fork() before exec() cannot keep daemon.instance.lock held across drop.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

pub struct Store {
    space_id: String,
    global_home: PathBuf,
    home: PathBuf,
    data_dir: PathBuf,
    store_dir: PathBuf,
    data_store_dir: PathBuf,
    cache_dir: PathBuf,
    data_cache_dir: PathBuf,
    run_dir: PathBuf,
    index_db_path: PathBuf,
    config: Config,
    security: ArcSwap<LiveSecurityBundle>,
    security_reload_lock: Mutex<()>,
    replica: RwLock<ReplicaIdentity>,
    clock: HlcClock,
    writer: Mutex<WriteState>,
    graph: ArcSwap<MemoryGraph>,
    graph_dirty: std::sync::atomic::AtomicBool,
    scope_redirects: ArcSwap<BTreeMap<String, String>>,
    in_flight_staged_snapshots: Arc<Mutex<HashSet<String>>>,
    metrics: StoreMetrics,
    // Drop order matters: `writer` (SQLite + WAL) drops BEFORE `_storage_lock`, which drops
    // BEFORE `_instance_lock` (exact reverse of acquisition order `instance -> storage -> writer`).
    _storage_lock: StorageWriterLock,
    _instance_lock: Option<Arc<InstanceLockGuard>>,
}

impl Store {
    /// Attach an exclusive OS file lock (e.g. `run/daemon.instance.lock`) held for this `Store`'s lifetime.
    pub fn with_instance_lock(mut self, lock: fs::File) -> Self {
        self._instance_lock = Some(Arc::new(InstanceLockGuard::new(lock)));
        self
    }

    /// Share an exclusive OS file lock across every `Store` instance owned by a daemon process so
    /// `daemon.instance.lock` cannot unlock until the very last `Store` has dropped its
    /// `store.writer.lock` (even if an async connection task drops `AppState` after server return).
    pub fn with_shared_instance_lock(mut self, lock: Arc<InstanceLockGuard>) -> Self {
        self._instance_lock = Some(lock);
        self
    }

    /// Clone the shared `daemon.instance.lock` guard attached to this `Store`, if any.
    pub fn shared_instance_lock(&self) -> Option<Arc<InstanceLockGuard>> {
        self._instance_lock.clone()
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }
    pub fn global_home(&self) -> &Path {
        &self.global_home
    }
    pub fn home(&self) -> &Path {
        &self.home
    }
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    pub fn store_dir(&self) -> &Path {
        &self.store_dir
    }
    pub fn data_store_dir(&self) -> &Path {
        &self.data_store_dir
    }
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
    pub fn data_cache_dir(&self) -> &Path {
        &self.data_cache_dir
    }
    pub fn hydrated_cache_dir(&self) -> PathBuf {
        self.data_cache_dir.join("hydrated")
    }
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn live_security(&self) -> Arc<LiveSecurityBundle> {
        let current = self.security.load_full();
        let stamps = security::SecurityFileStamps::capture(
            &self.global_home,
            current.credentials_file(),
        );
        if current.stamps_match(&stamps) {
            return current;
        }
        let _guard = self
            .security_reload_lock
            .lock()
            .expect("security reload lock poisoned");
        let latest = self.security.load_full();
        let fresh_stamps = security::SecurityFileStamps::capture(
            &self.global_home,
            latest.credentials_file(),
        );
        if latest.stamps_match(&fresh_stamps) {
            return latest;
        }
        let next = Arc::new(latest.reload_from(&self.global_home, &self.space_id));
        self.security.store(next.clone());
        next
    }
    pub fn live_config(&self) -> Config {
        self.live_security().config.clone()
    }
    pub fn live_credentials(&self) -> CredentialsFile {
        self.live_security().space_credentials.clone()
    }
    /// Atomically load both live space `Config` and matching `CredentialsFile` from one
    /// `LiveSecurityBundle` generation (`R12-P1-12`).
    pub fn live_config_and_credentials(&self) -> (Config, CredentialsFile) {
        let sec = self.live_security();
        (sec.config.clone(), sec.space_credentials.clone())
    }
    pub fn replica(&self) -> ReplicaIdentity {
        self.replica.read().expect("replica lock poisoned").clone()
    }
    pub fn wal_op_count(&self) -> usize {
        self.writer
            .lock()
            .expect("store writer mutex poisoned")
            .oplog
            .wal_op_count()
    }
    fn graph_with_writer_locked(&self, ws: &WriteState) -> Arc<MemoryGraph> {
        if self.graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            if let Ok(rebuilt) = MemoryGraph::build_from_db(&ws.conn) {
                self.graph.store(Arc::new(rebuilt));
                self.graph_dirty
                    .store(false, std::sync::atomic::Ordering::Release);
            }
        }
        self.graph.load_full()
    }
    pub fn graph(&self) -> Arc<MemoryGraph> {
        if self.graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            let ws = self.writer.lock().expect("store writer mutex poisoned");
            return self.graph_with_writer_locked(&ws);
        }
        self.graph.load_full()
    }
    /// Resolve any scope ID through the active cycle-safe `scope_redirects` projection.
    pub fn resolve_canonical_scope(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return DEFAULT_SCOPE_ID.to_string();
        }
        self.scope_redirects
            .load()
            .get(trimmed)
            .cloned()
            .unwrap_or_else(|| trimmed.to_string())
    }
    /// Resolve any `ScopeFilter` through the active cycle-safe `scope_redirects` projection.
    pub fn resolve_scope_filter(&self, filter: ScopeFilter) -> ScopeFilter {
        match filter {
            ScopeFilter::All => ScopeFilter::All,
            ScopeFilter::Exact { scope_id } => ScopeFilter::Exact {
                scope_id: self.resolve_canonical_scope(&scope_id),
            },
            ScopeFilter::Layered { project } => {
                let resolved = self.resolve_canonical_scope(&project);
                if resolved == DEFAULT_SCOPE_ID {
                    ScopeFilter::Exact {
                        scope_id: DEFAULT_SCOPE_ID.to_string(),
                    }
                } else {
                    ScopeFilter::Layered { project: resolved }
                }
            }
        }
    }
    pub fn metrics_snapshot(&self) -> StoreMetricsSnapshot {
        self.metrics.snapshot()
    }

    pub(super) fn in_flight_staged_snapshot_ids(&self) -> HashSet<String> {
        self.in_flight_staged_snapshots
            .lock()
            .expect("in-flight staged snapshots mutex poisoned")
            .clone()
    }

    pub(crate) fn open_read_conn(&self) -> Result<Connection> {
        let conn = Connection::open(&self.index_db_path)?;
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA query_only = ON;")?;
        Ok(conn)
    }

    /// Persist a managed blob into content-addressed `store/blobs/sha256/<ab>/<cd>/<hash>`.
    pub fn write_managed_blob(&self, bytes: &[u8]) -> Result<String> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let dir = self
            .data_store_dir
            .join("blobs")
            .join("sha256")
            .join(&hash[0..2])
            .join(&hash[2..4]);
        fs::create_dir_all(&dir)?;
        let target = dir.join(&hash);
        let already_intact = fs::read(&target)
            .is_ok_and(|existing| blake3::hash(&existing).to_hex().as_str() == hash);
        if !already_intact {
            crate::replica::atomic_write_bytes(&target, bytes)?;
        }
        Ok(hash)
    }

    pub fn managed_blob_path(&self, hash: &str) -> PathBuf {
        if hash.len() < 4 {
            return self.data_store_dir.join("blobs").join("sha256").join(hash);
        }
        self.data_store_dir
            .join("blobs")
            .join("sha256")
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(hash)
    }

    /// Persist a content-addressed Todo image into `store/blobs/images/<64hex>.<ext>`.
    pub fn write_todo_image_blob(&self, bytes: &[u8], ext: &str) -> Result<(String, PathBuf)> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let blob_file = format!("{}.{}", hash, ext);
        let dir = self.data_store_dir.join("blobs").join("images");
        fs::create_dir_all(&dir)?;
        let target = dir.join(&blob_file);
        if !target.exists() {
            crate::replica::atomic_write_bytes(&target, bytes)?;
        }
        Ok((blob_file, target))
    }

    pub fn todo_image_blob_path(&self, blob_file: &str) -> Option<(PathBuf, &'static str)> {
        let mime = kernel_core::models::mime_for_valid_image_blob_file(blob_file)?;
        let path = self.data_store_dir.join("blobs").join("images").join(blob_file);
        Some((path, mime))
    }

    fn enrich_todo_attachments(&self, todo: &mut Todo) {
        memories_todos::enrich_todo_attachments_in_dir(&self.data_store_dir, todo);
    }

    pub fn secret_guard(&self) -> SecretGuard {
        self.live_security().secret_guard.clone()
    }

    /// Validate and sanitize payload text against the live atomic security bundle
    /// (stripping `<private>...</private>` tags and matching static regexes + known credentials
    /// across live config and credential rotations).
    pub fn guard_text(&self, text: &str) -> Result<String, CoreError> {
        let sec = self.live_security();
        sec.secret_guard.apply(text, &sec.config.redact_mode)
    }

}
