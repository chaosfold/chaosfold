mod assets_recipes;
mod cache_sync;
mod commit;
mod commit_receipts;
mod compaction;
mod evals_reflect;
mod learnings;
mod memories_todos;
mod monotonic_op;
mod open;
mod open_recovery;
mod read_gate;
mod revision_cas;
mod row_mappers;
mod search_queries;
mod security;
mod session_delta;
mod session_signals;
mod sessions;
mod shadow_db;
mod staged_tails;
mod transcript_activity;
mod transcript_chunk;
mod transcript_ingest;
mod transcripts;
mod workstreams;

pub use crate::apply::AssetMutationOutcome;
pub use assets_recipes::{AssetSearchCandidate, FolderRenameScan};
pub use commit::{CommitOutcome, ForkRescueDecision};
pub use revision_cas::{
    compute_active_views_set_token, compute_eval_case_revision, compute_folder_assets_state_token,
    compute_linked_todos_state_token, RevisionCheck, RevisionConflictError, RevisionTarget,
};
pub use compaction::DoctorReport;
pub use evals_reflect::eval_case_matches_memory_refs;
pub use learnings::{
    compute_learning_state_token, learning_state_check, merge_promoted_memory_ids,
    InboxLearningSummary,
};
pub use memories_todos::{ActivityItem, WorkstreamTimelineStats};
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
pub use staged_tails::{StagedTailBag, StagedTailEntry};
pub use transcript_chunk::sanitize_session_dir_name;
pub use transcript_ingest::TranscriptIngestReport;
pub use transcripts::{
    AtomicTranscriptPurgePlan, HydrateChunkOutcome, TranscriptRemoteObjectRecord,
    WorkstreamActivityEvidence,
};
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

mod writer_gate {
    use super::{StoreShared, WriteState};
    use std::cell::RefCell;
    use std::sync::Mutex;

    thread_local! {
        static HELD_WRITER_GATES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    }

    struct ReentryGuard {
        gate_addr: usize,
    }

    impl ReentryGuard {
        fn enter(gate: &StoreGate) -> Self {
            let gate_addr = std::ptr::from_ref(gate) as usize;
            HELD_WRITER_GATES.with(|held| {
                let mut stack = held.borrow_mut();
                assert!(
                    !stack.contains(&gate_addr),
                    "re-entrant acquisition of Store::writer on the same thread (gate=0x{gate_addr:x})"
                );
                stack.push(gate_addr);
            });
            Self { gate_addr }
        }
    }

    impl Drop for ReentryGuard {
        fn drop(&mut self) {
            HELD_WRITER_GATES.with(|held| {
                let mut stack = held.borrow_mut();
                if let Some(pos) = stack.iter().rposition(|&addr| addr == self.gate_addr) {
                    stack.remove(pos);
                }
            });
        }
    }

    /// Co-located ownership gate pairing one store's `StoreShared` with its exclusive
    /// `Mutex<WriteState>`.
    ///
    /// Defense-in-depth guarantees:
    /// 1. `mutex` is private to `mod writer_gate`, so no sibling submodule under `store::*`
    ///    can acquire `.writer.lock()` directly or pair one store's lock with another's state.
    /// 2. `call_locked` accepts a non-capturing function pointer
    ///    `fn(&StoreShared, &mut WriteState, A) -> R`, so rustc rejects accidental lexical
    ///    `&self` (`&Store`) captures inside locked closures at compile time.
    /// 3. `ReentryGuard` detects per-thread same-gate re-entry BEFORE locking `mutex`, so even
    ///    explicit smuggling of `&Store` through `arg: A` or indirect synchronous callbacks fails
    ///    fast with a diagnostic panic instead of deadlocking forever.
    pub(super) struct StoreGate {
        shared: StoreShared,
        mutex: Mutex<WriteState>,
    }

    impl StoreGate {
        pub(super) fn new(shared: StoreShared, state: WriteState) -> Self {
            Self {
                shared,
                mutex: Mutex::new(state),
            }
        }

        pub(super) fn shared(&self) -> &StoreShared {
            &self.shared
        }

        pub(super) fn call_locked<A, R>(
            &self,
            arg: A,
            f: fn(&StoreShared, &mut WriteState, A) -> R,
        ) -> R {
            let _reentry = ReentryGuard::enter(self);
            let mut ws = self.mutex.lock().expect("store writer mutex poisoned");
            f(&self.shared, &mut ws, arg)
        }
    }
}

/// Shared non-writer-locked state of a `Store`.
///
/// Structurally never holds `Mutex<WriteState>` and exposes no `Store::writer`-acquiring
/// methods (`Store::graph()`, `Store::wal_op_count()`, `Store::open_read_conn()`). Locked
/// helpers operating solely on `(&StoreShared, &mut WriteState)` therefore cannot accidentally
/// capture `&Store` to re-enter `Store::writer` on the same thread.
struct StoreShared {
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
    graph: ArcSwap<MemoryGraph>,
    graph_dirty: std::sync::atomic::AtomicBool,
    projection_dirty_for_reads: std::sync::atomic::AtomicBool,
    transcript_remote_objects_gen: std::sync::atomic::AtomicU64,
    scope_redirects: ArcSwap<BTreeMap<String, String>>,
    swap_gate: Arc<read_gate::SwapDrainGate>,
    in_flight_staged_snapshots: Arc<Mutex<HashSet<String>>>,
    metrics: StoreMetrics,
    telemetry: crate::telemetry::db::TelemetryStore,
}

pub(super) struct RemoteObjectsGenGuard<'a> {
    counter: &'a std::sync::atomic::AtomicU64,
}

impl<'a> RemoteObjectsGenGuard<'a> {
    pub(super) fn arm(counter: &'a std::sync::atomic::AtomicU64) -> Self {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self { counter }
    }
}

impl Drop for RemoteObjectsGenGuard<'_> {
    fn drop(&mut self) {
        self.counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub struct Store {
    gate: writer_gate::StoreGate,
    // Drop order matters: `gate` (`StoreShared`, then SQLite + WAL `WriteState`) drops BEFORE
    // `_storage_lock`, which drops BEFORE `_instance_lock` (exact reverse of acquisition order).
    _storage_lock: StorageWriterLock,
    _instance_lock: Option<Arc<InstanceLockGuard>>,
}

impl StoreShared {
    fn live_security(&self) -> Arc<LiveSecurityBundle> {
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

    fn replica(&self) -> ReplicaIdentity {
        self.replica.read().expect("replica lock poisoned").clone()
    }

    fn ensure_reads_clean(&self) -> Result<()> {
        if self
            .projection_dirty_for_reads
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(anyhow!(
                "store SQLite projection is behind WAL / dirty after an interrupted swap or commit; reopen store to recover"
            ));
        }
        Ok(())
    }

    pub(super) fn commit_tx_with_remote_gen(
        &self,
        tx: rusqlite::Transaction<'_>,
        remote_objects_changed: bool,
    ) -> rusqlite::Result<()> {
        let _guard = remote_objects_changed
            .then(|| RemoteObjectsGenGuard::arm(&self.transcript_remote_objects_gen));
        tx.commit()
    }

    pub(super) fn mark_projection_dirty(&self, ws: &mut WriteState) {
        ws.wal_projection_dirty = true;
        self.projection_dirty_for_reads
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.transcript_remote_objects_gen
            .fetch_add(2, std::sync::atomic::Ordering::SeqCst);
        self.graph.store(Arc::new(MemoryGraph::default()));
        self.scope_redirects.store(Arc::new(BTreeMap::new()));
    }

    fn try_graph_with_writer_locked(&self, ws: &WriteState) -> Result<Arc<MemoryGraph>> {
        super::store::commit::ensure_projection_clean(ws)?;
        self.ensure_reads_clean()?;
        if self.graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            let rebuilt = MemoryGraph::build_from_db(&ws.conn)?;
            self.graph.store(Arc::new(rebuilt));
            self.graph_dirty
                .store(false, std::sync::atomic::Ordering::Release);
        }
        Ok(self.graph.load_full())
    }

    fn graph_with_writer_locked(&self, ws: &WriteState) -> Arc<MemoryGraph> {
        if ws.wal_projection_dirty
            || self
                .projection_dirty_for_reads
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Arc::new(MemoryGraph::default());
        }
        if self.graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            if let Ok(rebuilt) = MemoryGraph::build_from_db(&ws.conn) {
                self.graph.store(Arc::new(rebuilt));
                self.graph_dirty
                    .store(false, std::sync::atomic::Ordering::Release);
            }
        }
        self.graph.load_full()
    }

    fn resolve_canonical_scope(&self, raw: &str) -> String {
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

    fn in_flight_staged_snapshot_ids(&self) -> HashSet<String> {
        self.in_flight_staged_snapshots
            .lock()
            .expect("in-flight staged snapshots mutex poisoned")
            .clone()
    }
}

impl Store {
    fn shared(&self) -> &StoreShared {
        self.gate.shared()
    }

    /// Execute a locked writer operation through a non-capturing function pointer so the body
    /// receives only `(&StoreShared, &mut WriteState)` and cannot accidentally capture `&Store`.
    fn with_writer<A, R>(
        &self,
        arg: A,
        f: fn(&StoreShared, &mut WriteState, A) -> R,
    ) -> R {
        self.gate.call_locked(arg, f)
    }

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
        &self.shared().space_id
    }
    pub fn global_home(&self) -> &Path {
        &self.shared().global_home
    }
    pub fn home(&self) -> &Path {
        &self.shared().home
    }
    pub fn data_dir(&self) -> &Path {
        &self.shared().data_dir
    }
    pub fn store_dir(&self) -> &Path {
        &self.shared().store_dir
    }
    pub fn data_store_dir(&self) -> &Path {
        &self.shared().data_store_dir
    }
    pub fn cache_dir(&self) -> &Path {
        &self.shared().cache_dir
    }
    pub fn data_cache_dir(&self) -> &Path {
        &self.shared().data_cache_dir
    }
    pub fn hydrated_cache_dir(&self) -> PathBuf {
        self.shared().data_cache_dir.join("hydrated")
    }
    pub fn run_dir(&self) -> &Path {
        &self.shared().run_dir
    }
    pub fn config(&self) -> &Config {
        &self.shared().config
    }
    pub fn live_security(&self) -> Arc<LiveSecurityBundle> {
        self.shared().live_security()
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
        self.shared().replica()
    }
    pub fn wal_op_count(&self) -> usize {
        self.with_writer((), |_, ws, ()| ws.oplog.wal_op_count())
    }
    pub fn is_projection_dirty(&self) -> bool {
        self.shared()
            .projection_dirty_for_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn try_graph(&self) -> Result<Arc<MemoryGraph>> {
        self.shared().ensure_reads_clean()?;
        if self.shared().graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            return self.with_writer((), |shared, ws, ()| shared.try_graph_with_writer_locked(ws));
        }
        // Load snapshot BEFORE checking `projection_dirty_for_reads` so a concurrent poison
        // (`dirty=true` -> clear `ArcSwap`) can never produce `Ok(empty)` on a stale read.
        let g = self.shared().graph.load_full();
        self.shared().ensure_reads_clean()?;
        Ok(g)
    }
    pub fn graph(&self) -> Arc<MemoryGraph> {
        if self.is_projection_dirty() {
            return Arc::new(MemoryGraph::default());
        }
        if self.shared().graph_dirty.load(std::sync::atomic::Ordering::Acquire) {
            return self.with_writer((), |shared, ws, ()| shared.graph_with_writer_locked(ws));
        }
        let g = self.shared().graph.load_full();
        if self.is_projection_dirty() {
            return Arc::new(MemoryGraph::default());
        }
        g
    }
    /// Checked scope redirect resolution that fails closed when the projection is dirty (`SEAM_01`).
    pub fn try_resolve_canonical_scope(&self, raw: &str) -> Result<String> {
        let resolved = self.shared().resolve_canonical_scope(raw);
        self.shared().ensure_reads_clean()?;
        Ok(resolved)
    }
    /// Checked scope filter resolution that fails closed when the projection is dirty (`SEAM_01`).
    pub fn try_resolve_scope_filter(&self, filter: ScopeFilter) -> Result<ScopeFilter> {
        let resolved = self.resolve_scope_filter(filter);
        self.shared().ensure_reads_clean()?;
        Ok(resolved)
    }
    /// Resolve any scope ID through the active cycle-safe `scope_redirects` projection.
    pub fn resolve_canonical_scope(&self, raw: &str) -> String {
        self.shared().resolve_canonical_scope(raw)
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
        self.shared().metrics.snapshot()
    }

    pub(crate) fn open_read_conn(&self) -> Result<read_gate::ReadConnGuard> {
        let swap_guard = self.shared().swap_gate.acquire_read();
        self.shared().ensure_reads_clean()?;
        let conn = Connection::open_with_flags(
            &self.shared().index_db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA query_only = ON;")?;
        Ok(read_gate::ReadConnGuard::from_parts(conn, swap_guard))
    }

    /// Execute a multi-statement read-only closure inside a single SQLite `DEFERRED` snapshot
    /// transaction so alias lookups and dependent queries always observe the same MVCC generation.
    pub(crate) fn with_read_snapshot<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let mut guard = self.open_read_conn()?;
        let tx = guard
            .conn_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
        f(&tx)
    }

    /// Persist a managed blob into content-addressed `store/blobs/sha256/<ab>/<cd>/<hash>`.
    pub fn write_managed_blob(&self, bytes: &[u8]) -> Result<String> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let dir = self
            .shared()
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
            return self.shared().data_store_dir.join("blobs").join("sha256").join(hash);
        }
        self.shared()
            .data_store_dir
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
        let dir = self.shared().data_store_dir.join("blobs").join("images");
        fs::create_dir_all(&dir)?;
        let target = dir.join(&blob_file);
        if !target.exists() {
            crate::replica::atomic_write_bytes(&target, bytes)?;
        }
        Ok((blob_file, target))
    }

    pub fn todo_image_blob_path(&self, blob_file: &str) -> Option<(PathBuf, &'static str)> {
        let mime = kernel_core::models::mime_for_valid_image_blob_file(blob_file)?;
        let path = self.shared().data_store_dir.join("blobs").join("images").join(blob_file);
        Some((path, mime))
    }

    fn enrich_todo_attachments(&self, todo: &mut Todo) {
        memories_todos::enrich_todo_attachments_in_dir(&self.shared().data_store_dir, todo);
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

#[cfg(test)]
mod split_lock_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn writer_gate_self_heals_dirty_graph_and_fails_fast_on_reentry_without_poisoning() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let store = Store::open(dir_a.path()).unwrap();
        let other = Store::open(dir_b.path()).unwrap();

        // Direct `Store::with_writer` and `StoreGate::call_locked` both accept non-capturing fn pointers.
        let gate_fn: fn(&Store, (), fn(&StoreShared, &mut WriteState, ()) -> usize) -> usize =
            Store::with_writer::<(), usize>;
        let raw_gate_fn: fn(
            &writer_gate::StoreGate,
            (),
            fn(&StoreShared, &mut WriteState, ()) -> usize,
        ) -> usize = writer_gate::StoreGate::call_locked::<(), usize>;
        assert_eq!(gate_fn(&store, (), |_, ws, ()| ws.oplog.wal_op_count()), 0);
        assert_eq!(raw_gate_fn(&store.gate, (), |_, ws, ()| ws.oplog.wal_op_count()), 0);

        // Distinct stores may nest `with_writer` on the same thread without false-positive panic.
        assert_eq!(store.with_writer(&other, |_, _, b| b.wal_op_count()), 0);

        // Even explicit `&Store` or capturing-closure smuggling through `arg: A` fails fast via
        // `ReentryGuard` BEFORE acquiring the mutex; catching the inner panic leaves the outer
        // critical section and mutex completely intact and unpoisoned.
        let (direct_smuggle_err, closure_smuggle_err) = store.with_writer(&store, |_, _, s| {
            let direct =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.wal_op_count()));
            let via_closure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let cb = || s.wal_op_count();
                cb()
            }));
            (direct.is_err(), via_closure.is_err())
        });
        assert!(direct_smuggle_err, "same-store re-entry via arg must fail fast");
        assert!(closure_smuggle_err, "same-store re-entry via closure arg must fail fast");

        // Mutex remains healthy and unpoisoned after caught inner re-entry panics.
        assert_eq!(store.wal_op_count(), 0);

        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: "mem_split_lock".into(),
                    key: "demo.split-lock".into(),
                    name: "split-lock".into(),
                    title: "Split Lock Proof".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Proves StoreShared locked graph self-heal without re-locking".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "knowledge".into(),
                    stage: String::new(),
                    actionability: "reference".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-12T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                }],
            )
            .unwrap();

        store.shared().graph.store(Arc::new(MemoryGraph::default()));
        store.shared().graph_dirty.store(true, Ordering::Release);
        let healed = store.with_writer((), |shared, ws, ()| {
            shared
                .graph_with_writer_locked(ws)
                .nodes_by_key
                .contains_key("demo.split-lock")
        });
        assert!(healed);
        assert!(!store.shared().graph_dirty.load(Ordering::Acquire));
    }
}
