use crate::apply::{
    apply_ops_batch_in_tx_with_store, index_transcript_chunk_bytes, reindex_transcript_turn_fts,
};
use crate::graph::{GraphNodeSummary, MemoryGraph};
use crate::oplog::{LocalSegmentRef, OpLogManager};
use crate::replica::{atomic_write_json, load_or_init_replica, mint_replica_id, ReplicaIdentity};
use crate::schema::configure_and_init;
use crate::snapshot::{
    LocalCompactReport, SnapshotManager, SnapshotManifest, SnapshotRestoreReport,
    StagedLocalSnapshot, MAX_RAW_CHUNK_BYTES,
};
use crate::tables_db::TablesDb;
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
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteIngestReport {
    pub segments_ingested: usize,
    pub ops_applied: usize,
    pub graph_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptIngestReport {
    pub session_id: String,
    pub host: String,
    pub skipped: bool,
    pub skip_reason: String,
    pub new_turns: usize,
    pub new_user_turns: usize,
    pub new_signal_turns: usize,
    pub byte_offset: i64,
    pub chunk_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub sealed_segments: usize,
    pub total_ops_replayed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub snapshot_chunks: usize,
    pub live_counts: BTreeMap<String, i64>,
    pub rebuilt_counts: BTreeMap<String, i64>,
    pub count_mismatches: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_mismatches: Vec<String>,
    pub dangling_active_load_next: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamSummary {
    pub id: String,
    pub scope_id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    pub goal: String,
    pub repo_refs: Vec<String>,
    pub revision: String,
    pub created_at: String,
    pub updated_at: String,
    pub refs_count: i64,
    pub open_todos_count: i64,
    #[serde(default)]
    pub done_todos_count: i64,
    #[serde(default)]
    pub blocked_todos_count: i64,
    #[serde(default)]
    pub cautions_count: i64,
    #[serde(default)]
    pub caution_preview: String,
    #[serde(default)]
    pub blockers_count: i64,
    #[serde(default)]
    pub blocker_preview: String,
    #[serde(default)]
    pub next_step_preview: String,
    #[serde(default)]
    pub stage_preview: String,
    #[serde(default)]
    pub latest_milestone: String,
    #[serde(default)]
    pub latest_milestone_at: Option<String>,
    pub state_bytes: i64,
    pub has_canvas: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_todo_id: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub child_workstreams_count: i64,
    #[serde(default)]
    pub active_children_count: i64,
    #[serde(default)]
    pub ready_children_count: i64,
    #[serde(default)]
    pub waiting_children_count: i64,
    #[serde(default)]
    pub done_children_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstreamRefMeta {
    pub id: String,
    pub workstream_id: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub content_bytes: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxLearningSummary {
    pub total: usize,
    pub high_signal: usize,
    pub recent_observations: usize,
    pub stale_observations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityItem {
    pub id: String,
    pub source_type: String, // timeline | learning | memory
    pub kind: String,
    pub timestamp: String,
    pub title: String,
    pub summary: String,
    pub entity_ref: String,
    pub workstream_slug: String,
    pub status: String,
}

struct WriteState {
    conn: Connection,
    oplog: OpLogManager,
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
    credentials_file: Option<PathBuf>,
    index_db_path: PathBuf,
    config: Config,
    secret_guard: SecretGuard,
    replica: RwLock<ReplicaIdentity>,
    clock: HlcClock,
    writer: Mutex<WriteState>,
    graph: ArcSwap<MemoryGraph>,
    tables_db: TablesDb,
    _instance_lock: Option<fs::File>,
}

impl Drop for Store {
    fn drop(&mut self) {
        // Explicitly release POSIX flock() before closing the fd so a concurrent sibling
        // fork() before exec() cannot keep daemon.instance.lock held across drop.
        if let Some(lock) = self._instance_lock.take() {
            let _ = fs2::FileExt::unlock(&lock);
        }
    }
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        Self::open_with_layout(StoreLayout::single(home))
    }

    pub fn open_with_layout(layout: StoreLayout) -> Result<Self> {
        fs::create_dir_all(&layout.memory_dir)?;
        fs::create_dir_all(&layout.data_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&layout.memory_dir, fs::Permissions::from_mode(0o700));
            let _ = fs::set_permissions(&layout.data_dir, fs::Permissions::from_mode(0o700));
        }

        let store_dir = layout.memory_dir.join("store");
        let data_store_dir = layout.data_dir.join("store");
        let cache_dir = layout.memory_dir.join("cache");
        let data_cache_dir = layout.data_dir.join("cache");
        let run_dir = layout.run_dir;
        fs::create_dir_all(store_dir.join("ops"))?;
        fs::create_dir_all(data_store_dir.join("blobs").join("transcripts"))?;
        fs::create_dir_all(data_store_dir.join("tables"))?;
        fs::create_dir_all(cache_dir.join("transcripts"))?;
        fs::create_dir_all(cache_dir.join("thumbnails"))?;
        fs::create_dir_all(data_cache_dir.join("hydrated"))?;
        fs::create_dir_all(&run_dir)?;

        let config = Config::load_or_default(&layout.global_home)
            .effective_for_space(&layout.space_id);
        let global_creds = CredentialsFile::load_or_default(&layout.global_home);
        let space_creds = CredentialsFile::load_for_space(
            &layout.global_home,
            &layout.space_id,
            layout.credentials_file.as_deref(),
        );
        let secret_guard = SecretGuard::from_runtime(&[&global_creds, &space_creds]);
        let (replica, _rotated) = load_or_init_replica(&layout.memory_dir, &config.device_label)?;
        let clock = HlcClock::new(replica.replica_id.clone());
        let oplog = OpLogManager::open(&store_dir, replica.replica_id.clone())?;

        let index_db_path = cache_dir.join("index.db");
        let current_sealed_fp = OpLogManager::sealed_fingerprint(&store_dir)?;
        let local_snap = SnapshotManager::load_latest_local_manifest(&store_dir)?;

        let index_state = inspect_existing_index_db(&index_db_path, INDEX_INSPECT_BUSY_TIMEOUT_MS)?;
        let (schema_valid, existing_fp) = match index_state {
            ExistingIndexState::Valid { sealed_fingerprint } => (true, sealed_fingerprint),
            ExistingIndexState::Missing | ExistingIndexState::RebuildNeeded => (false, None),
        };

        let fast_wal_only = schema_valid && existing_fp.as_deref() == Some(current_sealed_fp.as_str());
        let wipe_existing = !fast_wal_only && (!schema_valid || local_snap.is_some());
        if wipe_existing && index_db_path.exists() {
            let _ = fs::remove_file(&index_db_path);
            let _ = fs::remove_file(cache_dir.join("index.db-wal"));
            let _ = fs::remove_file(cache_dir.join("index.db-shm"));
        }

        let mut conn = Connection::open(&index_db_path).context("open cache/index.db")?;
        configure_and_init(&conn)?;

        if fast_wal_only {
            if let Some(h) = local_snap.as_ref().and_then(|s| s.max_hlc.as_ref()) {
                clock.observe(h);
            }
            if let Some(ref h) = SnapshotManager::query_max_applied_hlc(&conn)? {
                clock.observe(h);
            }
            if read_applied_segments(&conn)?.is_none() {
                backfill_legacy_applied_segments(
                    &mut conn,
                    &store_dir,
                    &data_store_dir,
                    &clock,
                )?;
            }
            let wal_ops = OpLogManager::read_wal_only(&store_dir)?;
            if !wal_ops.is_empty() {
                for env in &wal_ops {
                    clock.observe(&env.hlc);
                }
                let tx = conn.transaction()?;
                let purge_plan =
                    apply_ops_batch_in_tx_with_store(&tx, &wal_ops, Some(&data_store_dir))?;
                tx.commit()?;
                purge_plan.execute();
            }
        } else {
            rebuild_conn_from_snapshot_or_oplog(
                &mut conn,
                &store_dir,
                &data_store_dir,
                Some(&clock))?;
            sync_applied_segments_from_disk(&conn, &store_dir)?;
        }
        persist_sealed_fingerprint(&store_dir, &conn)?;

        let initial_graph = MemoryGraph::build_from_db(&conn)?;
        let tables_db = TablesDb::open(&data_cache_dir)?;

        Ok(Self {
            space_id: layout.space_id,
            global_home: layout.global_home,
            home: layout.memory_dir,
            data_dir: layout.data_dir,
            store_dir,
            data_store_dir,
            cache_dir,
            data_cache_dir,
            run_dir,
            credentials_file: layout.credentials_file,
            index_db_path,
            config,
            secret_guard,
            replica: RwLock::new(replica),
            clock,
            writer: Mutex::new(WriteState { conn, oplog }),
            graph: ArcSwap::from_pointee(initial_graph),
            tables_db,
            _instance_lock: None,
        })
    }

    /// Attach an exclusive OS file lock (e.g. `run/daemon.instance.lock`) held for this `Store`'s lifetime.
    pub fn with_instance_lock(mut self, lock: fs::File) -> Self {
        self._instance_lock = Some(lock);
        self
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
    pub fn hydrated_cache_dir(&self) -> PathBuf {
        self.data_cache_dir.join("hydrated")
    }
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn live_config(&self) -> Config {
        Config::load_or_default(&self.global_home).effective_for_space(&self.space_id)
    }
    pub fn live_credentials(&self) -> CredentialsFile {
        CredentialsFile::load_for_space(
            &self.global_home,
            &self.space_id,
            self.credentials_file.as_deref(),
        )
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
    pub fn tables_db(&self) -> &TablesDb {
        &self.tables_db
    }
    pub fn graph(&self) -> Arc<MemoryGraph> {
        self.graph.load_full()
    }

    pub fn open_read_conn(&self) -> Result<Connection> {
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
            let tmp = dir.join(format!(".tmp-{}", ulid::Ulid::new()));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &target)?;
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
            let tmp = dir.join(format!(".tmp-{}", ulid::Ulid::new()));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &target)?;
        }
        Ok((blob_file, target))
    }

    pub fn todo_image_blob_path(&self, blob_file: &str) -> Option<(PathBuf, &'static str)> {
        let mime = kernel_core::models::mime_for_valid_image_blob_file(blob_file)?;
        let path = self.data_store_dir.join("blobs").join("images").join(blob_file);
        Some((path, mime))
    }

    fn enrich_todo_attachments(&self, todo: &mut Todo) {
        let img_dir = self.data_store_dir.join("blobs").join("images");
        for att in &mut todo.attachments {
            let candidate = img_dir.join(&att.blob_file);
            if candidate.is_file() {
                att.local_path = candidate.to_string_lossy().to_string();
            }
        }
    }

    pub fn secret_guard(&self) -> &SecretGuard {
        &self.secret_guard
    }

    /// Validate and sanitize payload text against the store's secret redaction guardrail
    /// (stripping `<private>...</private>` tags and matching static regexes + known credentials).
    /// `redact_mode` and `SecretGuard` are loaded at `Store::open_with_layout` (daemon startup),
    /// so edits to `config.toml` or `credentials.toml` take effect after restarting the daemon.
    pub fn guard_text(&self, text: &str) -> Result<String, CoreError> {
        self.secret_guard.apply(text, &self.config.redact_mode)
    }

    /// Atomically commit one or more domain operations to OpLog + SQLite + ArcSwap graph.
    pub fn commit_ops(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
    ) -> Result<Vec<OpEnvelope>> {
        self.commit_ops_checked(actor, scope_id, payloads, None)
    }

    /// Atomically validate `expected_revision` (if supplied) and commit ops under the
    /// serialized SQLite `BEGIN IMMEDIATE` writer transaction.
    pub fn commit_ops_checked(
        &self,
        actor: ActorRef,
        scope_id: Option<&str>,
        payloads: Vec<OpPayload>,
        revision_check: Option<&RevisionCheck>,
    ) -> Result<Vec<OpEnvelope>> {
        let scope = scope_id.unwrap_or(DEFAULT_SCOPE_ID).to_string();
        let scoped = payloads.into_iter().map(|p| (scope.clone(), p)).collect();
        self.commit_scoped_ops_checked(actor, scoped, revision_check)
    }

    /// Atomically commit a batch of ops where each op carries its own explicit `scope_id`
    /// in a single SQLite transaction + OpLog batch append.
    pub fn commit_scoped_ops(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
    ) -> Result<Vec<OpEnvelope>> {
        self.commit_scoped_ops_checked(actor, scoped_payloads, None)
    }

    /// Atomically validate `expected_revision` (if supplied) and commit scoped ops in one
    /// serialized `BEGIN IMMEDIATE` transaction + OpLog append.
    pub fn commit_scoped_ops_checked(
        &self,
        actor: ActorRef,
        scoped_payloads: Vec<(String, OpPayload)>,
        revision_check: Option<&RevisionCheck>,
    ) -> Result<Vec<OpEnvelope>> {
        if scoped_payloads.is_empty() {
            return Ok(Vec::new());
        }
        let mut touches_graph = false;
        let replica_id = self.replica().replica_id;

        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let mut envelopes = Vec::with_capacity(scoped_payloads.len());
        {
            let ws_ref = &mut *ws;
            let tx = ws_ref
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if let Some(chk) = revision_check {
                verify_revision_in_tx(&tx, chk)?;
            }
            for (scope_id, payload) in scoped_payloads {
                if op_affects_graph(&payload) {
                    touches_graph = true;
                }
                let hlc = self.clock.tick();
                envelopes.push(OpEnvelope {
                    op_id: ulid::Ulid::new().to_string(),
                    schema_v: OPLOG_SCHEMA_VERSION,
                    hlc,
                    replica_id: replica_id.clone(),
                    scope_id,
                    actor: actor.clone(),
                    payload,
                });
            }
            let purge_plan =
                apply_ops_batch_in_tx_with_store(&tx, &envelopes, Some(&self.data_store_dir))?;
            ws_ref.oplog.append_batch(&envelopes)?;
            tx.commit()?;
            purge_plan.execute();
        }
        if ws.oplog.wal_op_count() >= self.config.wal_seal_ops {
            let _ = seal_wal_and_mark_applied(&mut ws, &self.store_dir)?;
        }
        if touches_graph {
            let rebuilt = MemoryGraph::build_from_db(&ws.conn)?;
            self.graph.store(Arc::new(rebuilt));
        }

        Ok(envelopes)
    }

    pub fn seal_wal(&self) -> Result<Option<PathBuf>> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        seal_wal_and_mark_applied(&mut ws, &self.store_dir)
    }

    /// Rotate local replica_id (used on sync-time clone/fork detection when remote contains
    /// segments under our current replica_id that this machine never authored).
    pub fn rotate_replica_id(&self) -> Result<ReplicaIdentity> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let _ = seal_wal_and_mark_applied(&mut ws, &self.store_dir)?;
        let new_id = mint_replica_id();
        let updated = {
            let mut rep = self.replica.write().expect("replica lock poisoned");
            rep.replica_id = new_id.clone();
            rep.created_at = now_utc_rfc3339();
            rep.clone()
        };
        atomic_write_json(&self.home.join("replica.json"), &updated)?;
        self.clock.set_replica_id(new_id.clone());
        ws.oplog.set_replica_id(new_id)?;
        let _ = persist_sealed_fingerprint(&self.store_dir, &ws.conn);
        Ok(updated)
    }

    /// Incrementally replay newly downloaded remote sealed segments into live SQLite + FTS5 + ArcSwap graph.
    pub fn ingest_remote_segments(&self, seg_paths: &[PathBuf]) -> Result<RemoteIngestReport> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        apply_segment_paths_locked(
            &mut ws,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            &self.graph,
            seg_paths,
        )
    }

    /// Replay any sealed segments present under `store/ops/` that are neither covered by the active
    /// snapshot frontier nor recorded as applied in live `cache/index.db`.
    pub fn ingest_unapplied_local_segments(&self) -> Result<RemoteIngestReport> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &self.store_dir)?;
        let paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        apply_segment_paths_locked(
            &mut ws,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            &self.graph,
            &paths,
        )
    }

    // ---- Session & Workspace Hint Operations (Ephemeral Local Only) ----

    pub fn upsert_session(
        &self,
        session_id: &str,
        client_name: &str,
        cwd: &str,
        repo_root: &str,
        scope_id: &str,
    ) -> Result<SessionRecord> {
        let now = now_utc_rfc3339();
        let resolved_scope = if scope_id.trim().is_empty() {
            DEFAULT_SCOPE_ID
        } else {
            scope_id.trim()
        };
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn
            .query_row(
                "INSERT INTO sessions(session_id, client_name, scope_id, cwd, repo_root, started_at, last_seen_at, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    client_name = CASE WHEN excluded.client_name != '' THEN excluded.client_name ELSE sessions.client_name END,
                    scope_id = CASE WHEN excluded.scope_id != '' THEN excluded.scope_id ELSE sessions.scope_id END,
                    cwd = CASE
                        WHEN excluded.cwd != '' THEN excluded.cwd
                        WHEN sessions.cwd LIKE '%/.gemini/config/plugins/%'
                          OR sessions.cwd LIKE '%/.claude/plugins/%'
                          OR sessions.cwd LIKE '%/.codex/plugins/%'
                          OR sessions.cwd LIKE '%/.cursor/plugins/%' THEN ''
                        ELSE sessions.cwd
                    END,
                    repo_root = CASE
                        WHEN excluded.repo_root != '' THEN excluded.repo_root
                        WHEN sessions.repo_root LIKE '%/.gemini/config/plugins/%'
                          OR sessions.repo_root LIKE '%/.claude/plugins/%'
                          OR sessions.repo_root LIKE '%/.codex/plugins/%'
                          OR sessions.repo_root LIKE '%/.cursor/plugins/%' THEN ''
                        ELSE sessions.repo_root
                    END,
                    last_seen_at = excluded.last_seen_at,
                    status = 'active'
                 RETURNING session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                           touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                           chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                           unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                           last_persisted_at, started_at, last_seen_at, status",
                params![session_id, client_name, resolved_scope, cwd, repo_root, now],
                map_session_row,
            )
            .map_err(Into::into)
    }

    pub fn set_session_transcript_path(
        &self,
        session_id: &str,
        transcript_path: &str,
        seed_eof: bool,
    ) -> Result<()> {
        let trimmed = transcript_path.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let now = now_utc_rfc3339();
        let initial_len = if seed_eof {
            fs::metadata(trimmed).map(|m| m.len() as i64).unwrap_or(0)
        } else {
            0
        };
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "INSERT INTO sessions(session_id, transcript_path, chat_transcript_byte_off, started_at, last_seen_at, status)
             VALUES (?1, ?2, ?3, ?4, ?4, 'active')
             ON CONFLICT(session_id) DO UPDATE SET
                transcript_path = excluded.transcript_path,
                chat_transcript_byte_off = CASE
                    WHEN sessions.transcript_path = '' THEN excluded.chat_transcript_byte_off
                    ELSE sessions.chat_transcript_byte_off
                END,
                last_seen_at = excluded.last_seen_at",
            params![session_id, trimmed, initial_len, now])?;
        Ok(())
    }

    pub fn end_session(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE sessions SET status = 'ended', last_seen_at = ?2 WHERE session_id = ?1",
            params![session_id, now])?;
        Ok(())
    }

    pub fn bind_session_workstream(
        &self,
        session_id: &str,
        workstream_id: &str,
        cwd_or_repo: Option<&str>,
    ) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let ws_scope_raw: String = ws
            .conn
            .query_row(
                "SELECT scope_id FROM workstreams WHERE id = ?1",
                [workstream_id],
                map_string_col0,
            )
            .optional()?
            .unwrap_or_default();
        let ws_scope = if ws_scope_raw.trim().is_empty() {
            DEFAULT_SCOPE_ID
        } else {
            ws_scope_raw.trim()
        };
        ws.conn.execute(
            "INSERT INTO sessions(session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, started_at, last_seen_at, status)
             VALUES (?1, 'unknown', ?5, COALESCE(?3, ''), COALESCE(?3, ''), ?2, ?4, ?4, 'active')
             ON CONFLICT(session_id) DO UPDATE SET
                bound_workstream_id = excluded.bound_workstream_id,
                scope_id = CASE
                    WHEN sessions.scope_id = 'personal' AND excluded.scope_id != 'personal' THEN excluded.scope_id
                    ELSE sessions.scope_id
                END,
                last_seen_at = excluded.last_seen_at,
                status = 'active'",
            params![session_id, workstream_id, cwd_or_repo, now, ws_scope])?;
        if let Some(dir) = cwd_or_repo.filter(|s| !s.trim().is_empty()) {
            ws.conn.execute(
                "INSERT INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(repo_or_cwd) DO UPDATE SET
                    last_workstream_id = excluded.last_workstream_id,
                    updated_at = excluded.updated_at",
                params![dir, workstream_id, now])?;
        }
        for (hook_sid, hook_cwd) in find_correlated_hook_sessions(&ws.conn, session_id, false)? {
            ws.conn.execute(
                "UPDATE sessions SET bound_workstream_id = ?2, last_seen_at = ?3 WHERE session_id = ?1",
                params![hook_sid, workstream_id, now])?;
            if !hook_cwd.trim().is_empty() {
                ws.conn.execute(
                    "INSERT INTO cwd_workstream_hints(repo_or_cwd, last_workstream_id, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(repo_or_cwd) DO UPDATE SET
                        last_workstream_id = excluded.last_workstream_id,
                        updated_at = excluded.updated_at",
                    params![hook_cwd, workstream_id, now])?;
            }
        }
        Ok(())
    }

    pub fn unbind_sessions_from_workstream(&self, workstream_id: &str) -> Result<usize> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let n = ws.conn.execute(
            "UPDATE sessions SET bound_workstream_id = NULL, last_seen_at = ?2 WHERE bound_workstream_id = ?1",
            params![workstream_id, now])?;
        ws.conn.execute(
            "DELETE FROM cwd_workstream_hints WHERE last_workstream_id = ?1",
            params![workstream_id])?;
        Ok(n)
    }

    pub fn record_session_touch(&self, session_id: &str, touched_item: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let existing_res = ws.conn.query_row(
            "SELECT touched_files_json FROM sessions WHERE session_id = ?1",
            [session_id],
            map_string_col0,
        );
        let existing: Option<String> = existing_res.optional()?;
        let mut files: Vec<String> = existing
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !touched_item.is_empty() && !files.contains(&touched_item.to_string()) {
            files.push(touched_item.to_string());
            if files.len() > 100 {
                files.drain(0..(files.len() - 100));
            }
        }
        let files_json = serde_json::to_string(&files)?;
        ws.conn.execute(
            "INSERT INTO sessions(session_id, touched_files_json, started_at, last_seen_at, status)
             VALUES (?1, ?2, ?3, ?3, 'active')
             ON CONFLICT(session_id) DO UPDATE SET
                touched_files_json = excluded.touched_files_json,
                last_seen_at = excluded.last_seen_at",
            params![session_id, files_json, now])?;
        Ok(())
    }

    pub fn clear_session_touches(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE sessions
             SET touched_files_json = '[]',
                 exploration_count = 0,
                 last_reminded_touch_count = 0,
                 last_seen_at = ?2
             WHERE session_id = ?1",
            params![session_id, now])?;
        Ok(())
    }

    pub fn mark_session_unbound_nudge_sent(&self, session_id: &str) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE sessions SET unbound_nudge_sent = 1, last_seen_at = ?2 WHERE session_id = ?1",
            params![session_id, now])?;
        Ok(())
    }

    pub fn set_session_last_reminded_touch_count(&self, session_id: &str, count: i64) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE sessions SET last_reminded_touch_count = ?2, last_seen_at = ?3 WHERE session_id = ?1",
            params![session_id, count, now])?;
        Ok(())
    }

    /// Record up to 3 most-recently recalled conceptual memory keys on the active session
    /// (matched by explicit `session_id` or `cwd`/no-project fallback) for Recall->Extend Stop nudges.
    pub fn record_session_recalled_conceptual(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        keys: &[String],
    ) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
        for sid in sids {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT recalled_conceptual_keys_json FROM sessions WHERE session_id = ?1",
                    [&sid],
                    map_string_col0,
                )
                .optional()?;
            let mut list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            for clean in keys.iter().map(|k| k.trim()).filter(|k| !k.is_empty()) {
                list.retain(|x| x != clean);
                list.push(clean.to_string());
            }
            if list.len() > 5 {
                let drop_n = list.len() - 5;
                list.drain(0..drop_n);
            }
            let json_str = serde_json::to_string(&list)?;
            ws.conn.execute(
                "UPDATE sessions SET recalled_conceptual_keys_json = ?2, last_seen_at = ?3 WHERE session_id = ?1",
                params![sid, json_str, now])?;
        }
        Ok(())
    }

    /// Initialize or refresh the session's Graph Delta watermark and prompt timestamp (e.g. on `SessionStart`).
    pub fn init_session_graph_watermark(&self, session_id: &str, now_iso: &str) -> Result<()> {
        let ws = self.writer.lock().expect("writer mutex");
        let mut st = load_session_graph_state(&ws.conn, session_id)?.unwrap_or_default();
        st.last_watermark_at = now_iso.to_string();
        st.last_prompt_at = now_iso.to_string();
        save_session_graph_state(&ws.conn, session_id, &st)
    }

    /// Record memories and routers inspected by the session (`chaosfold navigate`, `chaosfold locate`, `chaosfold memory get`)
    /// so subsequent mid-session hooks can detect external revision drift and router child additions.
    pub fn record_session_graph_reads(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        read_keys: &[String],
        router_keys: &[String],
    ) -> Result<()> {
        if read_keys.is_empty() && router_keys.is_empty() {
            return Ok(());
        }
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
        if sids.is_empty() {
            return Ok(());
        }
        let g = self.graph();
        for sid in sids {
            let mut st = load_session_graph_state(&ws.conn, &sid)?.unwrap_or_default();
            for k in read_keys {
                if let Some(node) = g.nodes_by_key.get(k) {
                    st.read_revisions
                        .insert(node.key.clone(), node.revision.clone());
                }
            }
            for rk in router_keys {
                if let Some(rnode) = g.nodes_by_key.get(rk) {
                    if MemoryGraph::is_router_node(rnode) {
                        st.visited_routers
                            .insert(rnode.key.clone(), active_router_children(&g, rnode));
                    }
                }
            }
            save_session_graph_state(&ws.conn, &sid, &st)?;
        }
        Ok(())
    }

    /// Record a memory written by the current session so its own writes never echo back as external Graph Deltas.
    pub fn record_session_graph_self_write(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        written_key: &str,
    ) -> Result<()> {
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
        if sids.is_empty() {
            return Ok(());
        }
        let g = self.graph();
        let Some(node) = g.nodes_by_key.get(written_key) else {
            return Ok(());
        };
        for sid in sids {
            let mut st = load_session_graph_state(&ws.conn, &sid)?.unwrap_or_default();
            st.self_revisions
                .insert(node.key.clone(), node.revision.clone());
            st.read_revisions
                .insert(node.key.clone(), node.revision.clone());
            if st.visited_routers.contains_key(&node.key) {
                st.visited_routers
                    .insert(node.key.clone(), active_router_children(&g, node));
            }
            for pnode in node
                .reverse_load_next
                .iter()
                .filter_map(|pk| g.nodes_by_key.get(pk))
            {
                if st.visited_routers.contains_key(&pnode.key) {
                    st.visited_routers
                        .insert(pnode.key.clone(), active_router_children(&g, pnode));
                }
            }
            save_session_graph_state(&ws.conn, &sid, &st)?;
        }
        Ok(())
    }

    /// Evaluate zero-noise mid-session Graph Delta triggers (Revision Drift, Visited Router Child Addition,
    /// and >=1h Long-Gap Resume) and atomically advance session watermarks so each delta fires at most once.
    pub fn take_session_graph_delta_nudge(
        &self,
        session_id: &str,
        scope_filter: &ScopeFilter,
        now_utc: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<String>> {
        let now_iso = now_utc.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let ws = self.writer.lock().expect("writer mutex");
        let Some(mut st) = load_session_graph_state(&ws.conn, session_id)? else {
            let init = SessionGraphState {
                last_watermark_at: now_iso.clone(),
                last_prompt_at: now_iso,
                ..Default::default()
            };
            save_session_graph_state(&ws.conn, session_id, &init)?;
            return Ok(None);
        };

        let g = self.graph();
        let mut mentioned_keys: BTreeSet<String> = BTreeSet::new();
        let mut lines: Vec<String> = Vec::new();

        // 1. Revision Drift on memories previously read in this session
        let mut drifted_nodes: Vec<&GraphNodeSummary> = Vec::new();
        let mut rev_updates: Vec<(String, String)> = Vec::new();
        for (k, seen_rev, node) in st
            .read_revisions
            .iter()
            .filter_map(|(k, seen_rev)| g.nodes_by_key.get(k).map(|node| (k, seen_rev, node)))
        {
            if scope_filter.matches(&node.scope_id)
                && node.revision != *seen_rev
                && st.self_revisions.get(k) != Some(&node.revision)
            {
                drifted_nodes.push(node);
                rev_updates.push((node.key.clone(), node.revision.clone()));
            }
        }
        for (k, new_rev) in rev_updates {
            st.read_revisions.insert(k, new_rev);
        }
        if !drifted_nodes.is_empty() {
            drifted_nodes.sort_by(|a, b| {
                let inv_a = !a.superseded_by.is_empty() || a.status != "active";
                let inv_b = !b.superseded_by.is_empty() || b.status != "active";
                inv_b
                    .cmp(&inv_a)
                    .then_with(|| b.activation_score.total_cmp(&a.activation_score))
                    .then_with(|| a.key.cmp(&b.key))
            });
            let mut briefs = Vec::with_capacity(drifted_nodes.len());
            for n in &drifted_nodes {
                mentioned_keys.insert(n.key.clone());
                briefs.push(format_delta_node_brief(n));
            }
            lines.push(format!(
                "- Updated externally since read ({}): {} — run `chaosfold memory get <key>` to refresh.",
                briefs.len(),
                format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
            ));
        }

        // 2. New active `load_next` children under routers visited in this session
        for (rk, seen_children, rnode) in st.visited_routers.iter_mut().filter_map(|(rk, sc)| {
            g.nodes_by_key
                .get(rk)
                .filter(|rn| rn.status == "active" && scope_filter.matches(&rn.scope_id))
                .map(|rn| (rk, sc, rn))
        }) {
            let cur_children: Vec<String> = active_router_children(&g, rnode)
                .into_iter()
                .filter(|ck| {
                    g.nodes_by_key
                        .get(ck)
                        .is_some_and(|cn| scope_filter.matches(&cn.scope_id))
                })
                .collect();
            let mut added_nodes: Vec<&GraphNodeSummary> = cur_children
                .iter()
                .filter(|ck| !seen_children.contains(*ck) && !mentioned_keys.contains(*ck))
                .filter_map(|ck| g.nodes_by_key.get(ck))
                .filter(|cn| st.self_revisions.get(&cn.key) != Some(&cn.revision))
                .collect();
            *seen_children = cur_children;
            if !added_nodes.is_empty() {
                added_nodes.sort_by(|a, b| {
                    b.activation_score
                        .total_cmp(&a.activation_score)
                        .then_with(|| b.last_updated_at.cmp(&a.last_updated_at))
                });
                let mut briefs = Vec::with_capacity(added_nodes.len());
                for cn in added_nodes {
                    mentioned_keys.insert(cn.key.clone());
                    briefs.push(format_delta_node_brief(cn));
                }
                lines.push(format!(
                    "- New under router `{}` (+{}): {} — run `chaosfold memory get <key>` if relevant.",
                    rk,
                    briefs.len(),
                    format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
                ));
            }
        }

        // 3. Long-Gap Resume (>= 1h since previous prompt) across active in-scope memories
        let ref_ts = if st.last_prompt_at.is_empty() {
            &st.last_watermark_at
        } else {
            &st.last_prompt_at
        };
        let idle_long = chrono::DateTime::parse_from_rfc3339(ref_ts)
            .map(|dt| (now_utc - dt.with_timezone(&chrono::Utc)).num_seconds() >= LONG_GAP_RESUME_SECS)
            .unwrap_or(false);
        if idle_long && !st.last_watermark_at.is_empty() {
            let mut idle_nodes: Vec<&GraphNodeSummary> = g
                .nodes_by_key
                .values()
                .filter(|n| {
                    n.status == "active"
                        && scope_filter.matches(&n.scope_id)
                        && n.last_updated_at > st.last_watermark_at
                        && st.self_revisions.get(&n.key) != Some(&n.revision)
                        && !mentioned_keys.contains(&n.key)
                })
                .collect();
            if !idle_nodes.is_empty() {
                idle_nodes.sort_by(|a, b| {
                    b.last_updated_at
                        .cmp(&a.last_updated_at)
                        .then_with(|| b.activation_score.total_cmp(&a.activation_score))
                        .then_with(|| a.key.cmp(&b.key))
                });
                let briefs: Vec<String> = idle_nodes
                    .iter()
                    .map(|n| format_delta_node_brief(n))
                    .collect();
                lines.push(format!(
                    "- Added/updated while session idle (+{}): {} — run `chaosfold memory get <key>` if relevant.",
                    briefs.len(),
                    format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
                ));
            }
            st.last_watermark_at = now_iso.clone();
        }

        st.last_prompt_at = now_iso.clone();
        if !lines.is_empty() {
            st.last_watermark_at = now_iso;
        }
        save_session_graph_state(&ws.conn, session_id, &st)?;

        if lines.is_empty() {
            Ok(None)
        } else {
            Ok(Some(format!("[{} Graph Delta]\n{}", APP_NAME, lines.join("\n"))))
        }
    }

    /// Return true when any active session matched by `session_id` or `cwd` sits in a `project:*`
    /// scope and has unpersisted repo file edits (excluding `cmd:` / `tool:` markers).
    pub fn has_active_project_file_touches(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<bool> {
        let conn = self.open_read_conn()?;
        let sids = collect_target_session_ids(&conn, session_id, cwd)?;
        for sid in sids {
            let row_res = conn.query_row(
                "SELECT scope_id, touched_files_json FROM sessions WHERE session_id = ?1 AND status = 'active'",
                [&sid],
                map_string_pair_row,
            );
            if let Some((scope_id, touched_raw)) = row_res.optional()? {
                if scope_id != DEFAULT_SCOPE_ID {
                    let files: Vec<String> = serde_json::from_str(&touched_raw).unwrap_or_default();
                    if files.iter().any(|f| is_repo_file_touch(f)) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn record_session_exploration(&self, session_id: &str) -> Result<i64> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn
            .query_row(
                "INSERT INTO sessions(session_id, exploration_count, started_at, last_seen_at, status)
                 VALUES (?1, 1, ?2, ?2, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    exploration_count = sessions.exploration_count + 1,
                    last_seen_at = excluded.last_seen_at
                 RETURNING exploration_count",
                params![session_id, now],
                map_i64_col0,
            )
            .map_err(Into::into)
    }

    pub fn advance_session_chat_density(
        &self,
        session_id: &str,
        added_chars: i64,
        new_byte_off: i64,
    ) -> Result<(i64, i64, i64, i64)> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn
            .query_row(
                "INSERT INTO sessions(
                    session_id, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_transcript_byte_off, started_at, last_seen_at, status
                 ) VALUES (?1, 1, ?2, 1, ?3, ?4, ?4, 'active')
                 ON CONFLICT(session_id) DO UPDATE SET
                    chat_turns_since_persist = sessions.chat_turns_since_persist + 1,
                    chat_chars_since_persist = sessions.chat_chars_since_persist + excluded.chat_chars_since_persist,
                    chat_total_turns = sessions.chat_total_turns + 1,
                    chat_transcript_byte_off = excluded.chat_transcript_byte_off,
                    last_seen_at = excluded.last_seen_at
                 RETURNING chat_turns_since_persist, chat_chars_since_persist, chat_total_turns, chat_nudge_cooldown_until",
                params![session_id, added_chars.max(0), new_byte_off.max(0), now],
                map_chat_density_row,
            )
            .map_err(Into::into)
    }

    pub fn set_session_chat_cooldown(&self, session_id: &str, cooldown_until: i64) -> Result<()> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE sessions
             SET chat_turns_since_persist = 0,
                 chat_chars_since_persist = 0,
                 chat_nudge_cooldown_until = ?2,
                 last_seen_at = ?3
             WHERE session_id = ?1",
            params![session_id, cooldown_until, now])?;
        Ok(())
    }

    /// Record a symbolic external-data-access hint (e.g. "AWS S3 / R2 (env/SDK)") for a session
    /// so the next hook nudge can remind the agent once to catalog external sources zero-copy.
    /// Returns `true` if the hint was newly added (deduplicated per session).
    pub fn record_session_external_hint(&self, session_id: &str, hint: &str) -> Result<bool> {
        let clean = hint.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let existing: Option<String> = ws
            .conn
            .query_row(
                "SELECT pending_external_hints_json FROM sessions WHERE session_id = ?1",
                [session_id],
                map_string_col0,
            )
            .optional()?;
        let mut hints: Vec<String> = existing
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if hints.iter().any(|h| h == clean) {
            return Ok(false);
        }
        hints.push(clean.to_string());
        let json_str = serde_json::to_string(&hints)?;
        ws.conn.execute(
            "INSERT INTO sessions(session_id, pending_external_hints_json, started_at, last_seen_at, status)
             VALUES (?1, ?2, ?3, ?3, 'active')
             ON CONFLICT(session_id) DO UPDATE SET
                pending_external_hints_json = excluded.pending_external_hints_json,
                last_seen_at = excluded.last_seen_at",
            params![session_id, json_str, now])?;
        Ok(true)
    }

    /// Atomically drain pending external-data-access hints for a session once delivered.
    pub fn take_session_external_hints(&self, session_id: &str) -> Result<Vec<String>> {
        let ws = self.writer.lock().expect("writer mutex");
        let existing: Option<String> = ws
            .conn
            .query_row(
                "SELECT pending_external_hints_json FROM sessions WHERE session_id = ?1",
                [session_id],
                map_string_col0,
            )
            .optional()?;
        let hints: Vec<String> = existing
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !hints.is_empty() {
            ws.conn.execute(
                "UPDATE sessions SET pending_external_hints_json = '[]' WHERE session_id = ?1",
                [session_id])?;
        }
        Ok(hints)
    }

    /// Record structured datasets written in this session with 0 linked Dynamic Views so `chaosfold ws status`
    /// and a one-shot Stop hook can suggest scaffolding a View even when called from scripts.
    pub fn record_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        uris: &[String],
    ) -> Result<usize> {
        if uris.is_empty() {
            return Ok(0);
        }
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids_with_correlated(&ws.conn, session_id, cwd)?;
        let mut updated = 0usize;
        for sid in &sids {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                    [sid],
                    map_string_col0,
                )
                .optional()?;
            let mut list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let mut changed = false;
            for u in uris {
                let clean = u.trim();
                if !clean.is_empty() && !list.iter().any(|x| x == clean) {
                    list.push(clean.to_string());
                    changed = true;
                }
            }
            if changed {
                let json_str = serde_json::to_string(&list)?;
                ws.conn.execute(
                    "INSERT INTO sessions(session_id, pending_unlinked_datasets_json, started_at, last_seen_at, status)
                     VALUES (?1, ?2, ?3, ?3, 'active')
                     ON CONFLICT(session_id) DO UPDATE SET
                        pending_unlinked_datasets_json = excluded.pending_unlinked_datasets_json,
                        last_seen_at = excluded.last_seen_at",
                    params![sid, json_str, now])?;
                updated += 1;
            }
        }
        Ok(updated)
    }

    /// Remove dataset URIs from `pending_unlinked_datasets_json` once a Dynamic View binds them.
    pub fn clear_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        linked_uris: &[String],
    ) -> Result<usize> {
        if linked_uris.is_empty() {
            return Ok(0);
        }
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids_with_correlated(&ws.conn, session_id, cwd)?;
        let mut updated = 0usize;
        for sid in &sids {
            let existing: Option<String> = ws
                .conn
                .query_row(
                    "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                    [sid],
                    map_string_col0,
                )
                .optional()?;
            let mut list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let before = list.len();
            list.retain(|u| !linked_uris.iter().any(|lu| lu == u));
            if list.len() != before {
                let json_str = serde_json::to_string(&list)?;
                ws.conn.execute(
                    "UPDATE sessions SET pending_unlinked_datasets_json = ?2 WHERE session_id = ?1",
                    params![sid, json_str])?;
                updated += 1;
            }
        }
        Ok(updated)
    }

    /// Read pending unlinked dataset URIs tracked for this session / cwd (non-destructive).
    pub fn list_session_unlinked_datasets(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<Vec<String>> {
        let conn = self.open_read_conn()?;
        let sids = collect_target_session_ids_with_correlated(&conn, session_id, cwd)?;
        let mut out = Vec::new();
        for sid in &sids {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                    [sid],
                    map_string_col0,
                )
                .optional()?;
            let list: Vec<String> = existing
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            for u in list {
                if !out.iter().any(|x| x == &u) {
                    out.push(u);
                }
            }
        }
        Ok(out)
    }

    /// Atomically drain pending unlinked dataset URIs for a session on Stop hook (one-shot).
    pub fn take_session_unlinked_datasets(&self, session_id: &str) -> Result<Vec<String>> {
        let ws = self.writer.lock().expect("writer mutex");
        let existing: Option<String> = ws
            .conn
            .query_row(
                "SELECT pending_unlinked_datasets_json FROM sessions WHERE session_id = ?1",
                [session_id],
                map_string_col0,
            )
            .optional()?;
        let list: Vec<String> = existing
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !list.is_empty() {
            ws.conn.execute(
                "UPDATE sessions SET pending_unlinked_datasets_json = '[]' WHERE session_id = ?1",
                [session_id])?;
        }
        Ok(list)
    }

    pub fn mark_session_persisted(&self, session_id: &str) -> Result<usize> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let mut sids = vec![session_id.to_string()];
        for (hook_sid, _) in find_correlated_hook_sessions(&ws.conn, session_id, true)? {
            sids.push(hook_sid);
        }
        let mut updated = 0usize;
        for sid in &sids {
            let byte_off = current_session_transcript_len(&ws.conn, sid);
            let n = ws.conn.execute(
                "UPDATE sessions
                 SET last_persisted_at = ?2,
                     touched_files_json = '[]',
                     exploration_count = 0,
                     last_reminded_touch_count = 0,
                     unbound_nudge_sent = 0,
                     chat_turns_since_persist = 0,
                     chat_chars_since_persist = 0,
                     chat_nudge_cooldown_until = 0,
                     chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                     last_seen_at = ?2
                 WHERE session_id = ?1",
                params![sid, now, byte_off])?;
            updated += n;
        }
        Ok(updated)
    }

    /// Clear dirty Stop-hook counters for active sessions whose `cwd` or `repo_root` matches
    /// the CLI command's workspace directory (or recent no-project personal sessions when `cwd`
    /// is empty / non-project like `/` or `$HOME`).
    pub fn mark_cwd_sessions_persisted(&self, cwd: &str) -> Result<()> {
        let dir = cwd.trim();
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let matching = find_active_session_ids_for_cwd(&ws.conn, dir)?;
        for sid in &matching {
            let byte_off = current_session_transcript_len(&ws.conn, sid);
            ws.conn.execute(
                "UPDATE sessions
                 SET last_persisted_at = ?2,
                     touched_files_json = '[]',
                     exploration_count = 0,
                     last_reminded_touch_count = 0,
                     unbound_nudge_sent = 0,
                     chat_turns_since_persist = 0,
                     chat_chars_since_persist = 0,
                     chat_nudge_cooldown_until = 0,
                     chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                     last_seen_at = ?2
                 WHERE session_id = ?1",
                params![sid, now, byte_off])?;
        }
        Ok(())
    }

    /// Explicitly acknowledge a casual/off-topic turn without creating fake workstream entries:
    /// clears mutation, exploration, and chat-density counters and advances cooldown by 5 turns.
    pub fn ack_sessions(&self, session_id: Option<&str>, cwd: Option<&str>) -> Result<usize> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
        let mut updated = 0usize;
        for sid in &sids {
            let byte_off = current_session_transcript_len(&ws.conn, sid);
            let n = ws.conn.execute(
                "UPDATE sessions
                 SET last_persisted_at = ?2,
                     touched_files_json = '[]',
                     pending_unlinked_datasets_json = '[]',
                     exploration_count = 0,
                     last_reminded_touch_count = 0,
                     unbound_nudge_sent = 0,
                     chat_turns_since_persist = 0,
                     chat_chars_since_persist = 0,
                     chat_nudge_cooldown_until = chat_total_turns + 5,
                     chat_transcript_byte_off = CASE WHEN ?3 > 0 THEN ?3 ELSE chat_transcript_byte_off END,
                     last_seen_at = ?2
                 WHERE session_id = ?1",
                params![sid, now, byte_off])?;
            updated += n;
        }
        Ok(updated)
    }

    pub fn find_latest_active_session_for_cwd(&self, cwd: &str) -> Result<Option<SessionRecord>> {
        let dir = cwd.trim();
        if dir.is_empty() {
            return Ok(None);
        }
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions
             WHERE status = 'active'
               AND session_id != 'default'
               AND session_id NOT LIKE 'default:%'
               AND (cwd = ?1 OR repo_root = ?1 OR (repo_root != '' AND ?1 LIKE repo_root || '/%'))
             ORDER BY last_seen_at DESC
             LIMIT 1",
            [dir],
            map_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions WHERE session_id = ?1",
            [session_id],
            map_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_active_sessions(&self) -> Result<Vec<SessionRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, client_name, scope_id, cwd, repo_root, bound_workstream_id, transcript_path,
                    touched_files_json, exploration_count, chat_turns_since_persist, chat_chars_since_persist,
                    chat_total_turns, chat_nudge_cooldown_until, chat_transcript_byte_off,
                    unbound_nudge_sent, last_reminded_touch_count, recalled_conceptual_keys_json,
                    last_persisted_at, started_at, last_seen_at, status
             FROM sessions WHERE status = 'active' ORDER BY last_seen_at DESC")?;
        let rows = stmt.query_map([], map_session_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Scope-level fallback for fresh Git worktrees and unbound first-mutation nudges:
    /// returns up to `limit` recently updated active workstreams matching `scope_id` or sharing
    /// the workspace repo name in `repo_refs`.
    pub fn list_recent_workstreams_for_scope(
        &self,
        scope_id: &str,
        cwd: &str,
        limit: usize,
    ) -> Result<Vec<Workstream>> {
        if scope_id.trim().is_empty() || scope_id == DEFAULT_SCOPE_ID {
            return Ok(Vec::new());
        }
        let all = self.list_workstreams(Some("active"), &ScopeFilter::All)?;
        let repo_hint = scope_id
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let cwd_lower = cwd.to_ascii_lowercase();
        let mut matched: Vec<(bool, Workstream)> = Vec::new();
        for w in all {
            let cwd_ref_match = !cwd_lower.is_empty()
                && w.repo_refs.iter().any(|r| {
                    let rl = r.trim().trim_end_matches('/').to_ascii_lowercase();
                    !rl.is_empty() && (cwd_lower == rl || cwd_lower.starts_with(&format!("{}/", rl)))
                });
            let scope_match = w.scope_id == scope_id;
            let personal_ref_match = w.scope_id == DEFAULT_SCOPE_ID
                && (cwd_ref_match
                    || (!repo_hint.is_empty()
                        && w.repo_refs
                            .iter()
                            .any(|r| r.to_ascii_lowercase().contains(&repo_hint))));
            if scope_match || personal_ref_match {
                matched.push((cwd_ref_match, w));
            }
        }
        matched.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(matched.into_iter().take(limit).map(|(_, w)| w).collect())
    }

    /// Return `(total_chars, first_user_preview, last_assistant_preview)` for a Layer 0 transcript
    /// session so `/chaosfold-dream` never overlooks high-density open discussions with `signal_count == 0`.
    pub fn transcript_session_detail_stats(
        &self,
        session_id: &str,
    ) -> Result<(i64, String, String)> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT role, char_len, content FROM transcript_turns
             WHERE session_id = ?1
             ORDER BY turn_index ASC")?;
        let rows = stmt.query_map([session_id], map_turn_stats_row)?;
        let mut total_chars = 0i64;
        let mut first_user = String::new();
        let mut last_assistant = String::new();
        for r in rows {
            let (role, char_len, content) = r?;
            total_chars += char_len.max(0);
            let trimmed = content.trim();
            if role == "user" && first_user.is_empty() && !trimmed.is_empty() {
                first_user = truncate_preview(trimmed, 160);
            } else if role == "assistant" && !trimmed.is_empty() {
                last_assistant = truncate_preview(trimmed, 200);
            }
        }
        Ok((total_chars, first_user, last_assistant))
    }

    pub fn get_cwd_hint_workstream(&self, dir: &str) -> Result<Option<Workstream>> {
        if dir.trim().is_empty() {
            return Ok(None);
        }
        let conn = self.open_read_conn()?;
        let ws_res = conn.query_row(
            "SELECT last_workstream_id FROM cwd_workstream_hints WHERE repo_or_cwd = ?1",
            [dir],
            map_string_col0,
        );
        let ws_id: Option<String> = ws_res.optional()?;
        if let Some(id) = ws_id {
            let ws = self.get_workstream_by_id_or_slug(&id)?;
            return Ok(ws.filter(|w| w.status != "done" && w.status != "completed"));
        }
        Ok(None)
    }

    // ---- Entity Query Helpers ----

    pub fn get_memory(&self, id_or_key: &str) -> Result<Option<MemoryRecord>> {
        let conn = self.open_read_conn()?;
        let row_res = conn.query_row(
            "SELECT id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, revision, conflict_branches_json
             FROM memories
             WHERE deleted = 0 AND (id = ?1 OR key = ?1)",
            [id_or_key],
            map_memory_row,
        );
        let row = row_res.optional()?;

        let Some(mut mem) = row else {
            return Ok(None);
        };

        {
            let mut stmt = conn.prepare(
                "SELECT field, value FROM memory_set_items WHERE memory_id = ?1 AND deleted = 0 ORDER BY value ASC")?;
            let rows = stmt.query_map([&mem.id], map_string_pair_row)?;
            for r in rows {
                let (field, val) = r?;
                match field.as_str() {
                    "tags" => mem.tags.push(val),
                    "aliases" => mem.aliases.push(val),
                    "related_files" => mem.related_files.push(val),
                    "related_symbols" => mem.related_symbols.push(val),
                    "source_learning_ids" => mem.source_learning_ids.push(val),
                    "recent_confirmation_ids" => mem.recent_confirmation_ids.push(val),
                    _ => {}
                }
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT src_id, kind, dst_id FROM memory_edges
                 WHERE deleted = 0 AND (src_id = ?1 OR src_id = ?2)
                 ORDER BY kind ASC, dst_id ASC")?;
            let rows = stmt.query_map(params![&mem.id, &mem.key], map_string_triple_row)?;
            for r in rows {
                let (src, kind_str, dst) = r?;
                if let Some(kind) = EdgeKind::parse(&kind_str) {
                    mem.edges.push(MemoryEdge {
                        src_id: src,
                        kind,
                        dst_id: dst,
                    });
                }
            }
        }

        Ok(Some(mem))
    }

    pub fn list_memories(&self, include_inactive: bool) -> Result<Vec<MemoryRecord>> {
        let conn = self.open_read_conn()?;
        let sql = if include_inactive {
            "SELECT id FROM memories WHERE deleted = 0 ORDER BY key ASC"
        } else {
            "SELECT id FROM memories WHERE deleted = 0 AND status = 'active' ORDER BY key ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let id_rows = stmt.query_map([], map_string_col0)?;
        let ids: Vec<String> = id_rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.extend(self.get_memory(&id)?);
        }
        Ok(out)
    }

    pub fn get_workstream_by_id_or_slug(&self, id_or_slug: &str) -> Result<Option<Workstream>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, slug, title, status, goal, current_state,
                    decisions_json, blockers_json, open_questions_json, next_steps_json,
                    touched_files_json, provenance_json, repo_refs_json,
                    canvas_layout_json, revision, created_at, updated_at, cautions_json
             FROM workstreams
             WHERE deleted = 0 AND (id = ?1 OR slug = ?1)",
            [id_or_slug],
            map_workstream_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_workstreams(&self, status: Option<&str>, scope: &ScopeFilter) -> Result<Vec<Workstream>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, slug, title, status, goal, current_state,
                    decisions_json, blockers_json, open_questions_json, next_steps_json,
                    touched_files_json, provenance_json, repo_refs_json,
                    canvas_layout_json, revision, created_at, updated_at, cautions_json
             FROM workstreams WHERE deleted = 0",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status {
            sql.push_str(" AND status = ?");
            dyn_params.push(st.to_string().into());
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(
            " ORDER BY MAX(
                updated_at,
                COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = workstreams.id), ''),
                COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = workstreams.id), ''),
                COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = workstreams.id), '')
            ) DESC, slug ASC",
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_workstream_row)?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        out.sort_by(|a, b| b.pinned.cmp(&a.pinned));
        Ok(out)
    }

    pub fn list_workstream_refs(&self, workstream_id: &str) -> Result<Vec<WorkstreamRef>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, workstream_id, name, description, kind, content_md, metadata_json, created_at, updated_at
             FROM workstream_refs WHERE workstream_id = ?1 ORDER BY name ASC")?;
        let rows = stmt.query_map([workstream_id], map_workstream_ref_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_workstream_summaries(
        &self,
        status: Option<&str>,
        scope: &ScopeFilter,
    ) -> Result<Vec<WorkstreamSummary>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT w.id, w.scope_id, w.slug, w.title, w.status, w.goal, w.repo_refs_json,
                    w.revision, w.created_at,
                    MAX(
                        w.updated_at,
                        COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id), ''),
                        COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = w.id), ''),
                        COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = w.id), '')
                    ) AS last_activity_at,
                    (SELECT COUNT(*) FROM workstream_refs r WHERE r.workstream_id = w.id) AS refs_cnt,
                    (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status NOT IN ('done', 'cancelled')) AS open_todos_cnt,
                    (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status = 'done') AS done_todos_cnt,
                    (SELECT COUNT(*) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id AND t.status = 'blocked') AS blocked_todos_cnt,
                    w.blockers_json,
                    w.next_steps_json,
                    w.current_state,
                    (SELECT te.summary FROM timeline_events te WHERE te.workstream_id = w.id ORDER BY te.timestamp DESC LIMIT 1) AS latest_ms,
                    (SELECT te.timestamp FROM timeline_events te WHERE te.workstream_id = w.id ORDER BY te.timestamp DESC LIMIT 1) AS latest_ms_at,
                    LENGTH(w.current_state) AS state_bytes,
                    CASE WHEN w.canvas_layout_json IS NOT NULL AND w.canvas_layout_json != '{}' AND w.canvas_layout_json != '' THEN 1 ELSE 0 END AS has_canvas,
                    w.cautions_json,
                    w.provenance_json
             FROM workstreams w WHERE w.deleted = 0",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status.filter(|s| !s.is_empty()) {
            sql.push_str(" AND w.status = ?");
            dyn_params.push(st.to_string().into());
        }
        push_scope_sql(&mut sql, &mut dyn_params, "w.scope_id", scope);
        sql.push_str(" ORDER BY last_activity_at DESC, w.slug ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(dyn_params),
            map_workstream_summary_row)?;
        let mut out: Vec<WorkstreamSummary> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        enrich_workstream_summary_dag_stats(&conn, &mut out)?;
        out.sort_by(|a, b| b.pinned.cmp(&a.pinned));
        Ok(out)
    }

    /// Return up to `limit` most recent unreviewed (`status = 'inbox'`) `correction` / `pitfall`
    /// learnings linked to `ws_id` or `ws_slug` as a zero-latency bridge before `chaosfold dream` runs.
    pub fn list_workstream_pending_corrections(
        &self,
        ws_id: &str,
        ws_slug: &str,
        limit: usize,
    ) -> Result<Vec<LearningRecord>> {
        let conn = self.open_read_conn()?;
        let cap = limit.clamp(1, 20) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings
             WHERE status = 'inbox'
               AND learning_type IN ('correction', 'pitfall')
               AND (source_workstream_id = ?1 OR (?2 != '' AND source_slug = ?2))
             ORDER BY timestamp DESC
             LIMIT ?3")?;
        let rows = stmt.query_map(params![ws_id, ws_slug.trim(), cap], map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn search_workstream_refs(
        &self,
        workstream_id: &str,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<WorkstreamRefMeta>, usize)> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE workstream_id = ?");
        let mut base_params: Vec<rusqlite::types::Value> = vec![workstream_id.to_string().into()];
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            where_sql.push_str(" AND (lower(name) LIKE ? OR lower(description) LIKE ?)");
            base_params.push(pat.clone().into());
            base_params.push(pat.into());
        }
        let count_sql = format!("SELECT COUNT(*) FROM workstream_refs {}", where_sql);
        let total: i64 = conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(base_params.clone()),
            map_i64_col0)?;
        let mut list_params = base_params;
        list_params.push((limit.clamp(1, 200) as i64).into());
        list_params.push((offset as i64).into());
        let list_sql = format!(
            "SELECT id, workstream_id, name, description, kind, LENGTH(content_md), created_at, updated_at
             FROM workstream_refs {} ORDER BY updated_at DESC, name ASC LIMIT ? OFFSET ?",
            where_sql
        );
        let mut stmt = conn.prepare(&list_sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(list_params),
            map_workstream_ref_meta_row)?;
        let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((items, total.max(0) as usize))
    }

    pub fn get_workstream_ref(&self, workstream_id: &str, ref_id_or_name: &str) -> Result<Option<WorkstreamRef>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, workstream_id, name, description, kind, content_md, metadata_json, created_at, updated_at
             FROM workstream_refs WHERE workstream_id = ?1 AND (id = ?2 OR name = ?2)",
            params![workstream_id, ref_id_or_name],
            map_workstream_ref_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Look up any workstream reference directly by its `ref_*` ID across all workstreams
    /// (read-only; returns `(workstream_slug, WorkstreamRef)` without requiring session bind).
    pub fn get_workstream_ref_by_id(&self, ref_id: &str) -> Result<Option<(String, WorkstreamRef)>> {
        let conn = self.open_read_conn()?;
        let res = conn.query_row(
            "SELECT r.id, r.workstream_id, r.name, r.description, r.kind, r.content_md,
                    r.metadata_json, r.created_at, r.updated_at, w.slug
             FROM workstream_refs r
             JOIN workstreams w ON w.id = r.workstream_id
             WHERE r.id = ?1 AND w.deleted = 0",
            [ref_id],
            |r| {
                let wr = map_workstream_ref_row(r)?;
                let slug: String = r.get(9)?;
                Ok((slug, wr))
            },
        );
        let row = res.optional()?;
        Ok(row)
    }

    pub fn get_learning(&self, id_or_dl_id: &str) -> Result<Option<LearningRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings
             WHERE id = ?1 OR external_dl_id = ?1
             LIMIT 1",
            [id_or_dl_id],
            map_learning_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_todos(
        &self,
        workstream_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<Todo>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
             FROM todos WHERE deleted = 0",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(ws) = workstream_id {
            sql.push_str(" AND workstream_id = ?");
            dyn_params.push(ws.to_string().into());
        }
        if let Some(st) = status {
            if st == "open" {
                sql.push_str(" AND status NOT IN ('done', 'cancelled')");
            } else if st != "all" {
                sql.push_str(" AND status = ?");
                dyn_params.push(st.to_string().into());
            }
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(
            " ORDER BY CASE WHEN status IN ('done', 'cancelled') THEN 1 ELSE 0 END ASC, updated_at DESC, priority ASC LIMIT ?",
        );
        dyn_params.push((limit.clamp(1, 500) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_todo_row)?;
        let mut todos: Vec<Todo> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for t in &mut todos {
            self.enrich_todo_attachments(t);
        }
        Ok(todos)
    }

    /// Return every non-deleted Todo linked to `workstream_id` across all scopes with no row cap.
    /// Used by workstream cascade, scope migration, and open-todo warnings so >500-todo streams stay exact.
    pub fn list_all_todos_for_workstream(&self, workstream_id: &str) -> Result<Vec<Todo>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
             FROM todos WHERE deleted = 0 AND workstream_id = ?1
             ORDER BY CASE WHEN status IN ('done', 'cancelled') THEN 1 ELSE 0 END ASC, updated_at DESC, priority ASC",
        )?;
        let rows = stmt.query_map([workstream_id], map_todo_row)?;
        let mut todos: Vec<Todo> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for t in &mut todos {
            self.enrich_todo_attachments(t);
        }
        Ok(todos)
    }

    /// List all non-deleted todos within `scope` (unbounded, used by white-box `locate` search).
    pub fn list_all_todos_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<Todo>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                    source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
             FROM todos WHERE deleted = 0",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC, priority ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_todo_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_todo(&self, id: &str) -> Result<Option<Todo>> {
        let conn = self.open_read_conn()?;
        let mut opt = conn
            .query_row(
                "SELECT id, scope_id, workstream_id, title, description, status, priority, due_at,
                        source, blocker_reason, tags_json, attachments_json, revision, created_at, updated_at
                 FROM todos WHERE deleted = 0 AND id = ?1",
                [id],
                map_todo_row,
            )
            .optional()?;
        if let Some(ref mut t) = opt {
            self.enrich_todo_attachments(t);
        }
        Ok(opt)
    }

    pub fn list_learnings(&self, status: Option<&str>, limit: usize) -> Result<Vec<LearningRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status {
            sql.push_str(" AND status = ?");
            dyn_params.push(st.to_string().into());
        }
        sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 2000) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every learning within `scope` with no row cap (used by lossless vault/markdown exports).
    pub fn list_all_learnings_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<LearningRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY timestamp DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn find_learning_id_by_external_dl_id(&self, dl_id: &str) -> Result<Option<String>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id FROM learnings WHERE external_dl_id = ?1",
            [dl_id],
            map_string_col0,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_timeline(
        &self,
        workstream_id: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<TimelineEvent>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, timestamp, workstream_id, todo_id, kind, summary, details,
                    files_json, commit_sha, metadata_json
             FROM timeline_events WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(ws) = workstream_id {
            sql.push_str(" AND workstream_id = ?");
            dyn_params.push(ws.to_string().into());
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 500) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_timeline_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every timeline event within `scope` with no row cap (used by lossless vault/markdown exports).
    pub fn list_all_timeline_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<TimelineEvent>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, timestamp, workstream_id, todo_id, kind, summary, details,
                    files_json, commit_sha, metadata_json
             FROM timeline_events WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY timestamp DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_timeline_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_asset(&self, id_or_uri: &str) -> Result<Option<AssetRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0 AND (id = ?1 OR uri = ?1)",
            [id_or_uri],
            map_asset_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Resolve a `skill` asset by exact ID, `skill://...` URI, or short slug.
    pub fn resolve_skill_asset(
        &self,
        id_uri_or_slug: &str,
        scope: &ScopeFilter,
    ) -> Result<Option<AssetRecord>> {
        let key = id_uri_or_slug.trim();
        if key.is_empty() {
            return Ok(None);
        }
        if let Some(a) = self.get_asset(key)?.filter(|a| a.kind == "skill") {
            return Ok(Some(a));
        }
        if key.contains("://") {
            return Ok(None);
        }
        if let Some(a) = self
            .get_asset(&format!("skill://workspace/{}", key))?
            .filter(|a| a.kind == "skill" && scope.matches(&a.scope_id))
        {
            return Ok(Some(a));
        }
        for filt in [scope, &ScopeFilter::All] {
            let found = self
                .list_assets_filtered(None, Some("skill"), 500, filt, true)?
                .into_iter()
                .find(|a| kernel_core::skill_bundle::derive_skill_cache_slug(&a.uri, &a.id) == key);
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    pub fn list_assets(
        &self,
        query: Option<&str>,
        kind: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<AssetRecord>> {
        self.list_assets_filtered(query, kind, limit, scope, false)
    }

    pub fn list_assets_filtered(
        &self,
        query: Option<&str>,
        kind: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
        include_inactive: bool,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0",
        );
        if !include_inactive {
            sql.push_str(" AND verification_status NOT IN ('disabled', 'deprecated')");
        }
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(k) = kind {
            sql.push_str(" AND kind = ?");
            dyn_params.push(k.to_string().into());
        }
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            sql.push_str(" AND (lower(uri) LIKE ? OR lower(title) LIKE ? OR lower(description) LIKE ? OR lower(tags_json) LIKE ? OR lower(descriptor_json) LIKE ? OR lower(schema_json) LIKE ?)");
            for _ in 0..6 {
                dyn_params.push(pat.clone().into());
            }
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 500) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every non-deleted asset matching `kind` & `scope` with no row cap (used by lossless exports).
    pub fn list_all_assets_of_kind_in_scope(
        &self,
        kind: &str,
        scope: &ScopeFilter,
        include_inactive: bool,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets WHERE deleted = 0 AND kind = ?",
        );
        if !include_inactive {
            sql.push_str(" AND verification_status NOT IN ('disabled', 'deprecated')");
        }
        let mut dyn_params: Vec<rusqlite::types::Value> = vec![kind.to_string().into()];
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List every active non-deleted asset across all scopes without the 500-row UI cap.
    /// Used by background Data Plane sync sweeps and prefix/source deduplication.
    pub fn list_all_active_assets(&self) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets
             WHERE deleted = 0 AND verification_status NOT IN ('disabled', 'deprecated')
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// List active non-deleted assets matching an exact URI or URI prefix directly in SQL
    /// (filtering before ordering with no 500-row truncation prior to prefix match).
    pub fn list_assets_by_uri_prefix(
        &self,
        exact: &str,
        prefix: &str,
        scope: &ScopeFilter,
    ) -> Result<Vec<AssetRecord>> {
        let conn = self.open_read_conn()?;
        let escaped_prefix = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like_pat = format!("{}%", escaped_prefix);
        let mut sql = String::from(
            "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url,
                    mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
                    etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                    provenance_json, verification_status, revision, created_at, updated_at
             FROM assets
             WHERE deleted = 0 AND verification_status NOT IN ('disabled', 'deprecated')
               AND (uri = ? OR uri LIKE ? ESCAPE '\\')",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> =
            vec![exact.to_string().into(), like_pat.into()];
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY updated_at DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_asset_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Check if an active asset already indexes the exact path/URL or an enclosing directory prefix.
    pub fn find_asset_by_source_or_prefix(&self, path_or_url: &str) -> Result<Option<AssetRecord>> {
        let needle = path_or_url.trim().trim_end_matches('/');
        if needle.is_empty() {
            return Ok(None);
        }
        let assets = self.list_all_active_assets()?;
        for a in assets {
            let src = a.source_url.trim().trim_end_matches('/');
            let pref = a.remote_prefix.trim().trim_end_matches('/');
            let norm_needle = needle.strip_prefix("file://").unwrap_or(needle);
            let norm_src = src.strip_prefix("file://").unwrap_or(src);
            if (!src.is_empty() && (src == needle || norm_src == norm_needle))
                || (!pref.is_empty() && (pref == norm_needle || pref == needle))
            {
                return Ok(Some(a));
            }
            if !src.is_empty() && (needle.starts_with(&format!("{}/", src)) || norm_needle.starts_with(&format!("{}/", norm_src))) {
                return Ok(Some(a));
            }
            if !pref.is_empty() && norm_needle.starts_with(&format!("{}/", pref)) {
                return Ok(Some(a));
            }
        }
        Ok(None)
    }

    /// Record or update a passively discovered unindexed data-file candidate (local ephemeral).
    /// Preserves `dismissed`/`indexed` status so previously dismissed files are not resurfaced.
    #[allow(clippy::too_many_arguments)]
    pub fn record_asset_candidate(
        &self,
        path: &str,
        kind_hint: &str,
        ext: &str,
        byte_size: i64,
        session_id: &str,
        cwd: &str,
        suggested_virtual_path: &str,
    ) -> Result<bool> {
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let status: String = ws.conn.query_row(
            "INSERT INTO asset_candidates(path, kind_hint, ext, byte_size, first_seen_at, last_seen_at, seen_count, session_id, cwd, suggested_virtual_path, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1, ?6, ?7, ?8, 'pending')
             ON CONFLICT(path) DO UPDATE SET
                kind_hint = excluded.kind_hint,
                ext = excluded.ext,
                byte_size = excluded.byte_size,
                last_seen_at = excluded.last_seen_at,
                seen_count = asset_candidates.seen_count + 1,
                session_id = CASE WHEN excluded.session_id != '' THEN excluded.session_id ELSE asset_candidates.session_id END,
                cwd = CASE WHEN excluded.cwd != '' THEN excluded.cwd ELSE asset_candidates.cwd END,
                suggested_virtual_path = CASE WHEN excluded.suggested_virtual_path != '' THEN excluded.suggested_virtual_path ELSE asset_candidates.suggested_virtual_path END
             RETURNING status",
            params![path, kind_hint, ext, byte_size, now, session_id, cwd, suggested_virtual_path], map_string_col0)?;
        Ok(status == "pending")
    }

    pub fn list_asset_candidates(
        &self,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AssetCandidateRecord>> {
        let conn = self.open_read_conn()?;
        let cap = limit.clamp(1, 200) as i64;
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            let mut stmt = conn.prepare(
                "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                        seen_count, session_id, cwd, suggested_virtual_path, status
                 FROM asset_candidates WHERE status = ?1
                 ORDER BY last_seen_at DESC, path ASC LIMIT ?2")?;
            let rows = stmt.query_map(params![st, cap], map_asset_candidate_row)?;
            return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
        }
        let mut stmt = conn.prepare(
            "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                    seen_count, session_id, cwd, suggested_virtual_path, status
             FROM asset_candidates
             ORDER BY last_seen_at DESC, path ASC LIMIT ?1")?;
        let rows = stmt.query_map([cap], map_asset_candidate_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_unnudged_asset_candidates(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AssetCandidateRecord>> {
        let conn = self.open_read_conn()?;
        let cap = limit.clamp(1, 50) as i64;
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                        seen_count, session_id, cwd, suggested_virtual_path, status
                 FROM asset_candidates
                 WHERE status = 'pending' AND nudged_at = '' AND session_id = ?1
                 ORDER BY last_seen_at DESC, path ASC LIMIT ?2")?;
            let rows = stmt.query_map(params![sid, cap], map_asset_candidate_row)?;
            return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
        }
        let mut stmt = conn.prepare(
            "SELECT path, kind_hint, ext, byte_size, first_seen_at, last_seen_at,
                    seen_count, session_id, cwd, suggested_virtual_path, status
             FROM asset_candidates
             WHERE status = 'pending' AND nudged_at = ''
             ORDER BY last_seen_at DESC, path ASC LIMIT ?1")?;
        let rows = stmt.query_map([cap], map_asset_candidate_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn mark_asset_candidates_nudged(&self, paths: &[String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let now = now_utc_rfc3339();
        let ws = self.writer.lock().expect("writer mutex");
        let mut updated = 0usize;
        for p in paths {
            updated += ws.conn.execute(
                "UPDATE asset_candidates SET nudged_at = ?2 WHERE path = ?1 AND nudged_at = ''",
                params![p, now])?;
        }
        Ok(updated)
    }

    pub fn set_asset_candidate_status(&self, path: &str, status: &str) -> Result<bool> {
        let ws = self.writer.lock().expect("writer mutex");
        let n = ws.conn.execute(
            "UPDATE asset_candidates SET status = ?2 WHERE path = ?1",
            params![path, status])?;
        Ok(n > 0)
    }

    /// Mark any pending candidate matching `source_path` (exact or child path) as `'indexed'`.
    pub fn mark_candidates_indexed_for_source(&self, source_path: &str) -> Result<usize> {
        let norm = source_path
            .trim()
            .strip_prefix("file://")
            .unwrap_or(source_path.trim())
            .trim_end_matches('/');
        if norm.is_empty() {
            return Ok(0);
        }
        let prefix_pat = format!("{}/%", norm);
        let ws = self.writer.lock().expect("writer mutex");
        let n = ws.conn.execute(
            "UPDATE asset_candidates SET status = 'indexed'
             WHERE status = 'pending' AND (path = ?1 OR path LIKE ?2)",
            params![norm, prefix_pat])?;
        Ok(n)
    }

    pub fn list_recipes(&self, limit: usize) -> Result<Vec<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                    output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                    verification_status, revision, updated_at
             FROM recipes WHERE deleted = 0 ORDER BY updated_at DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 500) as i64], map_recipe_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_recipe_by_id_or_uri(&self, id_or_uri: &str) -> Result<Option<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                    output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                    verification_status, revision, updated_at
             FROM recipes WHERE deleted = 0 AND (uri = ?1 OR id = ?1)",
            [id_or_uri],
            map_recipe_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_views(&self, scope: &ScopeFilter, include_inactive: bool) -> Result<Vec<RecipeRecord>> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE deleted = 0 AND tier = 'view_v1'");
        let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params_v, "scope_id", scope);
        if !include_inactive {
            where_sql.push_str(
                " AND verification_status NOT IN ('disabled', 'deprecated', 'archived') AND instr(uri, '#') = 0",
            );
        }
        let sql = format!(
            "SELECT id, scope_id, uri, title, description, tier, version, body, input_assets_json,
                    output_asset, assertions_json, last_run_at, last_run_status, provenance_json,
                    verification_status, revision, updated_at
             FROM recipes {} ORDER BY updated_at DESC, uri ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_recipe_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn update_recipe_run_status_local(
        &self,
        id: &str,
        last_run_at: &str,
        last_run_status: &str,
    ) -> Result<()> {
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "UPDATE recipes SET last_run_at = ?2, last_run_status = ?3 WHERE id = ?1",
            params![id, last_run_at, last_run_status],
        )?;
        Ok(())
    }

    pub fn get_eval_case(&self, case_id: &str) -> Result<Option<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases WHERE case_id = ?1 OR id = ?1",
            [case_id],
            map_eval_case_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn record_eval_run(
        &self,
        case_id: &str,
        scope_id: &str,
        verdict: &str,
        trace_id: &str,
        summary: &Value,
    ) -> Result<String> {
        let run_id = kernel_core::models::new_ulid();
        let now = now_utc_rfc3339();
        let eff_scope = if scope_id.trim().is_empty() {
            DEFAULT_SCOPE_ID
        } else {
            scope_id.trim()
        };
        let op = OpPayload::EvalRunAppend {
            run_id: run_id.clone(),
            case_id: case_id.to_string(),
            verdict: verdict.to_string(),
            trace_id: trace_id.to_string(),
            summary: summary.clone(),
            ran_at: now,
        };
        self.commit_ops(ActorRef::default(), Some(eff_scope), vec![op])?;
        Ok(run_id)
    }

    pub fn latest_eval_runs(&self, limit: usize) -> Result<Vec<Value>> {
        let conn = self.open_read_conn()?;
        let sql = "SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at
             FROM (
                 SELECT run_id, case_id, scope_id, verdict, trace_id, summary_json, ran_at,
                        ROW_NUMBER() OVER (PARTITION BY case_id ORDER BY ran_at DESC, run_id DESC) AS rn
                 FROM eval_runs
             )
             WHERE rn = 1
             ORDER BY ran_at DESC, run_id DESC LIMIT ?1";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([limit.clamp(1, 500) as i64], map_eval_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_scopes(&self) -> Result<Vec<ScopeSummary>> {
        fn ensure_scope<'a>(
            m: &'a mut BTreeMap<String, ScopeSummary>,
            sid: &str,
        ) -> &'a mut ScopeSummary {
            m.entry(sid.to_string()).or_insert_with(|| ScopeSummary {
                scope_id: sid.to_string(),
                memory_count: 0,
                workstream_count: 0,
                todo_count: 0,
                learning_count: 0,
                eval_count: 0,
            })
        }

        let conn = self.open_read_conn()?;
        let mut map: BTreeMap<String, ScopeSummary> = BTreeMap::new();
        ensure_scope(&mut map, DEFAULT_SCOPE_ID);

        for (sql, idx) in [
            ("SELECT scope_id, COUNT(*) FROM memories WHERE deleted = 0 GROUP BY scope_id", 0usize),
            ("SELECT scope_id, COUNT(*) FROM workstreams WHERE deleted = 0 GROUP BY scope_id", 1),
            ("SELECT scope_id, COUNT(*) FROM todos WHERE deleted = 0 GROUP BY scope_id", 2),
            ("SELECT scope_id, COUNT(*) FROM learnings GROUP BY scope_id", 3),
            ("SELECT scope_id, COUNT(*) FROM eval_cases GROUP BY scope_id", 4),
        ] {
            let mut st = conn.prepare(sql)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (sid, cnt) = row?;
                let entry = ensure_scope(&mut map, &sid);
                match idx {
                    0 => entry.memory_count = cnt,
                    1 => entry.workstream_count = cnt,
                    2 => entry.todo_count = cnt,
                    3 => entry.learning_count = cnt,
                    _ => entry.eval_count = cnt,
                }
            }
        }
        Ok(map.into_values().collect())
    }

    pub fn merge_scope(
        &self,
        from_scope: &str,
        to_scope: &str,
        actor: ActorRef,
    ) -> Result<Value> {
        let from = from_scope.trim();
        let to = to_scope.trim();
        if from.is_empty() || to.is_empty() || from == to {
            return Err(anyhow!("from_scope and to_scope must be non-empty and distinct"));
        }
        let now = now_utc_rfc3339();
        let ops = self.commit_ops(
            actor,
            Some(to),
            vec![OpPayload::ScopeMerged {
                from_scope: from.to_string(),
                to_scope: to.to_string(),
                timestamp: now.clone(),
            }])?;
        Ok(serde_json::json!({
            "ok": true,
            "from_scope": from,
            "to_scope": to,
            "op_id": ops.first().map(|o| o.op_id.clone()),
            "timestamp": now,
        }))
    }

    pub fn entity_history(&self, entity_id_or_key: &str, limit: usize) -> Result<Vec<Value>> {
        let needle = entity_id_or_key.trim();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let resolved_mem_id = self.get_memory(needle)?.map(|m| m.id);
        let resolved_ws_id = self.get_workstream_by_id_or_slug(needle)?.map(|w| w.id);
        let (all_ops, _, _) = OpLogManager::read_all_ops(&self.store_dir)?;
        let mut matched: Vec<Value> = Vec::new();
        for env in all_ops.into_iter().rev() {
            let payload_val = serde_json::to_value(&env.payload).unwrap_or(Value::Null);
            let data = payload_val.get("data").unwrap_or(&payload_val);
            let matches_field = |k: &str| {
                data.get(k)
                    .and_then(|v| v.as_str())
                    .map(|s| {
                        s == needle
                            || resolved_mem_id.as_deref() == Some(s)
                            || resolved_ws_id.as_deref() == Some(s)
                    })
                    .unwrap_or(false)
            };
            if matches_field("id")
                || matches_field("key")
                || matches_field("slug")
                || matches_field("memory_id")
                || matches_field("workstream_id")
                || matches_field("case_id")
                || matches_field("session_id")
                || matches_field("src_id")
                || matches_field("from_scope")
                || matches_field("to_scope")
            {
                matched.push(serde_json::json!({
                    "op_id": env.op_id,
                    "hlc_ms": env.hlc.physical_ms,
                    "scope_id": env.scope_id,
                    "actor": env.actor,
                    "op": payload_val.get("op").and_then(|v| v.as_str()).unwrap_or("unknown"),
                    "data": data,
                }));
                if matched.len() >= limit.clamp(1, 200) {
                    break;
                }
            }
        }
        Ok(matched)
    }

    pub fn list_eval_cases(&self, limit: usize) -> Result<Vec<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases ORDER BY case_id ASC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 2000) as i64], map_eval_case_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_recall_trace(&self, trace_id: &str) -> Result<Option<RecallTraceRecord>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
             FROM recall_traces WHERE trace_id = ?1",
            [trace_id],
            map_recall_trace_row,
        )
        .optional()
        .map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_learnings(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        learning_type: Option<&str>,
        source_slug: Option<&str>,
        limit: usize,
        offset: usize,
        scope: &ScopeFilter,
    ) -> Result<(Vec<LearningRecord>, usize, BTreeMap<String, i64>)> {
        let conn = self.open_read_conn()?;
        let mut status_counts = BTreeMap::new();
        {
            let mut count_where = String::from("WHERE 1=1");
            let mut cparams: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut count_where, &mut cparams, "scope_id", scope);
            let sql = format!("SELECT status, COUNT(*) FROM learnings {} GROUP BY status", count_where);
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map(rusqlite::params_from_iter(cparams), map_string_i64_pair_row)?;
            for r in rows {
                let (k, v) = r?;
                status_counts.insert(k, v);
            }
        }

        let mut where_sql = String::from("WHERE 1=1");
        let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut base_params, "scope_id", scope);
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND status = ?");
            base_params.push(st.to_string().into());
        }
        if let Some(lt) = learning_type.filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND learning_type = ?");
            base_params.push(lt.to_string().into());
        }
        if let Some(slug) = source_slug.filter(|s| !s.is_empty()) {
            where_sql.push_str(
                " AND (source_slug = ? OR source_workstream_id = ? OR source_workstream_id IN (SELECT id FROM workstreams WHERE slug = ?))",
            );
            base_params.push(slug.to_string().into());
            base_params.push(slug.to_string().into());
            base_params.push(slug.to_string().into());
        }
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            where_sql.push_str(" AND (lower(summary) LIKE ? OR lower(details) LIKE ? OR lower(pattern_key) LIKE ? OR lower(source_slug) LIKE ? OR lower(external_dl_id) LIKE ?)");
            for _ in 0..5 {
                base_params.push(pat.clone().into());
            }
        }

        let count_sql = format!("SELECT COUNT(*) FROM learnings {}", where_sql);
        let total: i64 =
            conn.query_row(&count_sql, rusqlite::params_from_iter(base_params.clone()), map_i64_col0)?;

        let mut list_params = base_params;
        list_params.push((limit.clamp(1, 200) as i64).into());
        list_params.push((offset as i64).into());

        let list_sql = format!(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings {} ORDER BY timestamp DESC LIMIT ? OFFSET ?",
            where_sql
        );
        let mut stmt = conn.prepare(&list_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(list_params), map_learning_row)?;
        let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;

        Ok((items, total.max(0) as usize, status_counts))
    }

    pub fn inbox_learning_summary(
        &self,
        stale_obs_cutoff: &str,
        scope: &ScopeFilter,
    ) -> Result<InboxLearningSummary> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE status = 'inbox'");
        let mut params: Vec<rusqlite::types::Value> = vec![
            stale_obs_cutoff.to_string().into(),
            stale_obs_cutoff.to_string().into(),
        ];
        push_scope_sql(&mut where_sql, &mut params, "scope_id", scope);
        let sql = format!(
            "SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN learning_type IN ('correction', 'pitfall') THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN learning_type NOT IN ('correction', 'pitfall') AND timestamp >= ? THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN learning_type NOT IN ('correction', 'pitfall') AND timestamp < ? THEN 1 ELSE 0 END), 0)
             FROM learnings {}",
            where_sql
        );
        let (total, high_signal, recent_observations, stale_observations) =
            conn.query_row(&sql, rusqlite::params_from_iter(params), map_inbox_summary_row)?;
        Ok(InboxLearningSummary {
            total: total.max(0) as usize,
            high_signal: high_signal.max(0) as usize,
            recent_observations: recent_observations.max(0) as usize,
            stale_observations: stale_observations.max(0) as usize,
        })
    }

    pub fn list_prioritized_inbox_learnings(
        &self,
        high_signal_limit: usize,
        recent_obs_limit: usize,
        stale_obs_cutoff: &str,
        stale_obs_limit: usize,
    ) -> Result<(Vec<LearningRecord>, Vec<LearningRecord>)> {
        let conn = self.open_read_conn()?;
        let mut actionable = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                        source_sections, learning_type, pattern_key, summary, details, why_reusable,
                        suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
                 FROM learnings
                 WHERE status = 'inbox' AND learning_type IN ('correction', 'pitfall')
                 ORDER BY timestamp DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![high_signal_limit.clamp(1, 200) as i64], map_learning_row)?;
            for r in rows {
                actionable.push(r?);
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                        source_sections, learning_type, pattern_key, summary, details, why_reusable,
                        suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
                 FROM learnings
                 WHERE status = 'inbox'
                   AND learning_type NOT IN ('correction', 'pitfall')
                   AND timestamp >= ?1
                 ORDER BY timestamp DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(
                params![stale_obs_cutoff, recent_obs_limit.clamp(1, 200) as i64],
                map_learning_row,
            )?;
            for r in rows {
                actionable.push(r?);
            }
        }
        let mut stale_obs = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                        source_sections, learning_type, pattern_key, summary, details, why_reusable,
                        suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
                 FROM learnings
                 WHERE status = 'inbox'
                   AND learning_type NOT IN ('correction', 'pitfall')
                   AND timestamp < ?1
                 ORDER BY timestamp ASC LIMIT ?2",
            )?;
            let rows = stmt.query_map(
                params![stale_obs_cutoff, stale_obs_limit.clamp(1, 200) as i64],
                map_learning_row,
            )?;
            for r in rows {
                stale_obs.push(r?);
            }
        }
        Ok((actionable, stale_obs))
    }

    pub fn select_learnings_for_archive(
        &self,
        ids: &[String],
        learning_type: Option<&str>,
        before_ts: Option<&str>,
        dl_prefix: Option<&str>,
        status: Option<&str>,
        scope: &ScopeFilter,
    ) -> Result<Vec<LearningRecord>> {
        if !ids.is_empty() {
            let mut seen = std::collections::HashSet::new();
            let mut matched = Vec::new();
            for raw in ids {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(rec) = self.get_learning(trimmed)? {
                    if rec.status != "archived" && seen.insert(rec.id.clone()) {
                        matched.push(rec);
                    }
                }
            }
            return Ok(matched);
        }
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE status != 'archived'");
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params, "scope_id", scope);
        let eff_status = status.unwrap_or("inbox").trim();
        if !eff_status.is_empty() && eff_status != "all" {
            where_sql.push_str(" AND status = ?");
            params.push(eff_status.to_string().into());
        }
        if let Some(lt) = learning_type.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND learning_type = ?");
            params.push(lt.to_string().into());
        }
        if let Some(before) = before_ts.map(str::trim).filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND timestamp < ?");
            params.push(before.to_string().into());
        }
        if let Some(prefix) = dl_prefix.map(str::trim).filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND external_dl_id IS NOT NULL AND substr(external_dl_id, 1, length(?)) = ?");
            params.push(prefix.to_string().into());
            params.push(prefix.to_string().into());
        }
        let sql = format!(
            "SELECT id, scope_id, external_dl_id, timestamp, source_workstream_id, source_slug,
                    source_sections, learning_type, pattern_key, summary, details, why_reusable,
                    suggested_targets_json, related_files_json, see_also, status, promoted_memory_ids_json
             FROM learnings {} ORDER BY timestamp ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), map_learning_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn search_eval_cases(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
        scope: &ScopeFilter,
    ) -> Result<(Vec<EvalCaseRecord>, usize)> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE 1=1");
        let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut base_params, "scope_id", scope);
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND status = ?");
            base_params.push(st.to_string().into());
        }
        if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.to_lowercase());
            where_sql.push_str(" AND (lower(case_id) LIKE ? OR lower(question) LIKE ? OR lower(description) LIKE ? OR lower(tags_json) LIKE ?)");
            for _ in 0..4 {
                base_params.push(pat.clone().into());
            }
        }
        let count_sql = format!("SELECT COUNT(*) FROM eval_cases {}", where_sql);
        let total: i64 = conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(base_params.clone()),
            map_i64_col0)?;
        let mut list_params = base_params;
        list_params.push((limit.clamp(1, 200) as i64).into());
        list_params.push((offset as i64).into());
        let list_sql = format!(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases {} ORDER BY case_id ASC LIMIT ? OFFSET ?",
            where_sql
        );
        let mut stmt = conn.prepare(&list_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(list_params), map_eval_case_row)?;
        let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((items, total.max(0) as usize))
    }

    /// Return ALL eval cases matching `scope` (unbounded; used by eval runner, memory reverse links,
    /// and filtered MCP listing so late-alphabet cases like `z*` are never silently truncated).
    pub fn list_all_eval_cases_in_scope(&self, scope: &ScopeFilter) -> Result<Vec<EvalCaseRecord>> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE 1=1");
        let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
        push_scope_sql(&mut where_sql, &mut params_v, "scope_id", scope);
        let sql = format!(
            "SELECT id, scope_id, case_id, suite, case_type, status, description, question,
                    active_answer_id, current_answer_json, answer_history_json, evidence_json,
                    diagnostics_json, tags_json, updated_at
             FROM eval_cases {} ORDER BY case_id ASC",
            where_sql
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_eval_case_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Resolve an optional memory identifier (key, alias, or ULID) into all canonical target
    /// strings (`[raw, node.key, node.id]` deduplicated) for matching eval case references.
    pub fn resolve_memory_ref_targets(&self, src: Option<&str>) -> Vec<String> {
        let Some(raw) = src.map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let mut targets = vec![raw.to_string()];
        let graph = self.graph();
        if let Some(node) = graph
            .resolve_key(raw)
            .and_then(|k| graph.nodes_by_key.get(k))
        {
            if !targets.iter().any(|x| x == &node.key) {
                targets.push(node.key.clone());
            }
            if !targets.iter().any(|x| x == &node.id) {
                targets.push(node.id.clone());
            }
        }
        targets
    }

    /// Return all eval cases referencing `mem_id` or `mem_key` in `evidence` or `diagnostics.recall_surface`.
    pub fn list_eval_cases_for_memory(
        &self,
        mem_id: &str,
        mem_key: &str,
    ) -> Result<Vec<EvalCaseRecord>> {
        let targets = [mem_id.to_string(), mem_key.to_string()];
        let all = self.list_all_eval_cases_in_scope(&ScopeFilter::All)?;
        Ok(all
            .into_iter()
            .filter(|c| eval_case_matches_memory_refs(c, &targets))
            .collect())
    }

    /// Search and paginate eval cases with full `query`, `status`, `tag`, and `source_memory_keys` support.
    #[allow(clippy::too_many_arguments)]
    pub fn search_eval_cases_filtered(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        tag: Option<&str>,
        source_memory_keys: &[String],
        limit: usize,
        offset: usize,
        scope: &ScopeFilter,
    ) -> Result<(Vec<EvalCaseRecord>, usize)> {
        let all = self.list_all_eval_cases_in_scope(scope)?;
        let q_lower = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());
        let st_filter = status.filter(|s| !s.is_empty() && *s != "all");
        let tag_filter = tag.map(str::trim).filter(|s| !s.is_empty());

        let matched: Vec<EvalCaseRecord> = all
            .into_iter()
            .filter(|c| {
                if let Some(st) = st_filter {
                    if c.status != st {
                        return false;
                    }
                }
                if let Some(tg) = tag_filter {
                    if !c.tags.iter().any(|t| t.eq_ignore_ascii_case(tg)) {
                        return false;
                    }
                }
                if !source_memory_keys.is_empty()
                    && !eval_case_matches_memory_refs(c, source_memory_keys)
                {
                    return false;
                }
                if let Some(ref ql) = q_lower {
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        c.case_id,
                        c.question,
                        c.description,
                        c.current_answer,
                        c.evidence,
                        c.tags.join(" ")
                    )
                    .to_lowercase();
                    if !hay.contains(ql.as_str()) {
                        return false;
                    }
                }
                true
            })
            .collect();
        let total = matched.len();
        let page = matched
            .into_iter()
            .skip(offset)
            .take(limit.clamp(1, 500))
            .collect();
        Ok((page, total))
    }

    pub fn list_recall_traces(&self, limit: usize) -> Result<Vec<RecallTraceRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT trace_id, session_id, question, steps_json, outcome, notes, missing_target, created_at, updated_at
             FROM recall_traces ORDER BY updated_at DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 200) as i64], map_recall_trace_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Unified chronological activity stream combining explicit timeline_events,
    /// historical daily learnings, and recently updated memories.
    pub fn list_unified_activity(&self, limit: usize, scope: &ScopeFilter) -> Result<Vec<ActivityItem>> {
        let conn = self.open_read_conn()?;
        let lim = limit.clamp(1, 200) as i64;
        let mut items = Vec::new();

        // 1. Explicit timeline_events
        {
            let mut sql = String::from(
                "SELECT t.id, t.kind, t.timestamp, t.summary, t.details, COALESCE(w.slug, '')
                 FROM timeline_events t
                 LEFT JOIN workstreams w ON w.id = t.workstream_id
                 WHERE 1=1",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "t.scope_id", scope);
            sql.push_str(" ORDER BY t.timestamp DESC LIMIT ?");
            params_v.push(lim.into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_timeline_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        // 2. Historical learnings
        {
            let mut sql = String::from(
                "SELECT id, learning_type, timestamp, COALESCE(external_dl_id, id), summary, source_slug, status
                 FROM learnings WHERE 1=1",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "scope_id", scope);
            sql.push_str(" ORDER BY timestamp DESC LIMIT ?");
            params_v.push(lim.into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_learning_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        // 3. Recently updated memories
        {
            let mut sql = String::from(
                "SELECT key, layer, last_updated_at, title, description, status
                 FROM memories
                 WHERE deleted = 0 AND last_updated_at != ''",
            );
            let mut params_v: Vec<rusqlite::types::Value> = Vec::new();
            push_scope_sql(&mut sql, &mut params_v, "scope_id", scope);
            sql.push_str(" ORDER BY last_updated_at DESC LIMIT ?");
            params_v.push((lim / 2 + 10).into());
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_v), map_memory_activity_row)?;
            for r in rows {
                items.push(r?);
            }
        }

        items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        items.truncate(limit.clamp(1, 200));
        Ok(items)
    }

    pub fn list_reflection_proposals(
        &self,
        status: Option<&str>,
        limit: usize,
        scope: &ScopeFilter,
    ) -> Result<Vec<ReflectionProposal>> {
        let conn = self.open_read_conn()?;
        let mut sql = String::from(
            "SELECT id, scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at
             FROM reflection_proposals WHERE 1=1",
        );
        let mut dyn_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
            sql.push_str(" AND status = ?");
            dyn_params.push(st.to_string().into());
        }
        push_scope_sql(&mut sql, &mut dyn_params, "scope_id", scope);
        sql.push_str(" ORDER BY created_at DESC LIMIT ?");
        dyn_params.push((limit.clamp(1, 200) as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(dyn_params), map_reflection_proposal_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_reflection_proposal(&self, id: &str) -> Result<Option<ReflectionProposal>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT id, scope_id, kind, status, title, rationale, target_memory_key,
                    payload_json, source_trace_ids_json, source_learning_ids_json,
                    source_turn_refs_json, dream_run_id, created_at, resolved_at
             FROM reflection_proposals WHERE id = ?1",
            [id],
            map_reflection_proposal_row,
        )
        .optional()
        .map_err(Into::into)
    }

    // ---- Layer 0 Raw Episodic Transcript Archival & Dream Runs ----

    #[allow(clippy::too_many_arguments)]
    pub fn ingest_transcript_file(
        &self,
        source_path: &Path,
        host_hint: &str,
        session_id_override: Option<&str>,
        workstream_id: Option<&str>,
        cwd: &str,
        repo_root: &str,
        actor: ActorRef,
    ) -> Result<TranscriptIngestReport> {
        let source_str = source_path.to_string_lossy().to_string();
        if !self.config.transcripts.enabled {
            return Ok(TranscriptIngestReport {
                session_id: session_id_override.unwrap_or("").to_string(),
                host: host_hint.to_string(),
                skipped: true,
                skip_reason: "transcripts disabled in config".into(),
                new_turns: 0,
                new_user_turns: 0,
                new_signal_turns: 0,
                byte_offset: 0,
                chunk_id: None,
            });
        }
        for excl in &self.config.transcripts.exclude_paths {
            let ex = excl.trim();
            if !ex.is_empty() && (cwd.starts_with(ex) || source_str.starts_with(ex)) {
                return Ok(TranscriptIngestReport {
                    session_id: session_id_override.unwrap_or("").to_string(),
                    host: host_hint.to_string(),
                    skipped: true,
                    skip_reason: format!("excluded by path rule '{}'", ex),
                    new_turns: 0,
                    new_user_turns: 0,
                    new_signal_turns: 0,
                    byte_offset: 0,
                    chunk_id: None,
                });
            }
        }
        if !source_path.is_file() {
            return Err(anyhow!("transcript file not found: {:?}", source_path));
        }
        let meta = fs::metadata(source_path)?;
        let file_size = meta.len() as i64;

        let cursor_opt: Option<(String, String, i64, i64, i64, i64)> = {
            let conn = self.open_read_conn()?;
            conn.query_row(
                "SELECT session_id, host, byte_offset, line_count, next_turn_index, chunk_seq
                 FROM transcript_ingest_cursors WHERE source_path = ?1",
                [&source_str],
                map_cursor_row,
            )
            .optional()?
        };

        let cursor_missing = cursor_opt.is_none();
        let (session_id, prev_host, mut byte_offset, mut line_count, next_turn_index, mut chunk_seq) =
            match cursor_opt {
                Some(c) => c,
                None => {
                    let derived_sid = session_id_override
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|| derive_session_id_from_path(source_path));
                    (derived_sid, host_hint.to_string(), 0, 0, 0, 0)
                }
            };

        let is_purged = {
            let conn = self.open_read_conn()?;
            conn.query_row(
                "SELECT purged FROM transcript_sessions WHERE session_id = ?1",
                [&session_id],
                map_i64_col0,
            )
            .optional()?
            .unwrap_or(0)
                != 0
        };
        if is_purged {
            return Ok(TranscriptIngestReport {
                session_id,
                host: prev_host,
                skipped: true,
                skip_reason: "session was purged".into(),
                new_turns: 0,
                new_user_turns: 0,
                new_signal_turns: 0,
                byte_offset,
                chunk_id: None,
            });
        }

        if file_size < byte_offset {
            byte_offset = 0;
            line_count = 0;
        }
        if file_size == byte_offset {
            return Ok(TranscriptIngestReport {
                session_id,
                host: prev_host,
                skipped: true,
                skip_reason: "no new bytes".into(),
                new_turns: 0,
                new_user_turns: 0,
                new_signal_turns: 0,
                byte_offset,
                chunk_id: None,
            });
        }

        let mut file = File::open(source_path)?;
        file.seek(SeekFrom::Start(byte_offset as u64))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;

        // Only advance up to the last complete '\n' so in-flight partial writes are never torn.
        let complete_len = match buf.iter().rposition(|&b| b == b'\n') {
            Some(idx) => idx + 1,
            None => {
                return Ok(TranscriptIngestReport {
                    session_id,
                    host: prev_host,
                    skipped: true,
                    skip_reason: "no complete newline-terminated lines yet".into(),
                    new_turns: 0,
                    new_user_turns: 0,
                    new_signal_turns: 0,
                    byte_offset,
                    chunk_id: None,
                });
            }
        };

        let chunk_text = String::from_utf8_lossy(&buf[..complete_len]);
        let raw_lines: Vec<&str> = chunk_text.lines().collect();
        let new_offset = byte_offset + complete_len as i64;
        let new_line_count = line_count + raw_lines.len() as i64;

        let resolved_ws_id = workstream_id
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.get_session(&session_id)
                    .ok()
                    .flatten()
                    .and_then(|s| s.bound_workstream_id)
            });
        let fmt = TranscriptHostFormat::parse(host_hint);
        let live_cfg = self.live_config();
        let parsed = parse_transcript_lines(ParseTranscriptInput {
            lines: &raw_lines,
            format: fmt,
            session_id: &session_id,
            workstream_id: resolved_ws_id.as_deref(),
            start_line_no: line_count,
            start_turn_index: next_turn_index,
            max_turn_chars: live_cfg.transcripts.max_turn_chars,
            secret_guard: Some(&self.secret_guard),
            custom_signal_cues: Some(&live_cfg.transcripts.custom_signal_cues),
        });

        let now = now_utc_rfc3339();
        if parsed.turns.is_empty() {
            self.upsert_ingest_cursor(
                &source_str,
                &session_id,
                &parsed.detected_host,
                new_offset,
                new_line_count,
                next_turn_index,
                chunk_seq,
                file_size,
                &now)?;
            return Ok(TranscriptIngestReport {
                session_id,
                host: parsed.detected_host,
                skipped: true,
                skip_reason: "no user/assistant dialogue turns in delta".into(),
                new_turns: 0,
                new_user_turns: 0,
                new_signal_turns: 0,
                byte_offset: new_offset,
                chunk_id: None,
            });
        }

        let mut turns = parsed.turns;
        if cursor_missing {
            let (existing_chunks, max_end_turn): (i64, i64) = {
                let conn = self.open_read_conn()?;
                let qres = conn.query_row(
                    "SELECT COUNT(*), COALESCE(MAX(end_turn_index), -1) FROM transcript_chunks WHERE session_id = ?1",
                    [&session_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                );
                qres?
            };
            if existing_chunks > 0 {
                chunk_seq = existing_chunks;
                turns.retain(|t| t.turn_index > max_end_turn);
                if turns.is_empty() {
                    let recovered_next_turn = parsed.next_turn_index.max(max_end_turn + 1);
                    self.upsert_ingest_cursor(
                        &source_str,
                        &session_id,
                        &parsed.detected_host,
                        new_offset,
                        new_line_count,
                        recovered_next_turn,
                        chunk_seq,
                        file_size,
                        &now,
                    )?;
                    return Ok(TranscriptIngestReport {
                        session_id,
                        host: parsed.detected_host,
                        skipped: true,
                        skip_reason: "all turns already recorded (cursor recovered)".into(),
                        new_turns: 0,
                        new_user_turns: 0,
                        new_signal_turns: 0,
                        byte_offset: new_offset,
                        chunk_id: None,
                    });
                }
            }
        }

        let mut jsonl = String::new();
        let mut user_turn_count = 0i64;
        let mut signal_count = 0i64;
        for t in &turns {
            if t.role == "user" {
                user_turn_count += 1;
            }
            if !t.signal_tags.is_empty() {
                signal_count += 1;
            }
            jsonl.push_str(&serde_json::to_string(t)?);
            jsonl.push('\n');
        }

        let compressed = zstd::encode_all(jsonl.as_bytes(), 3).context("zstd compress transcript chunk")?;
        let full_hash = blake3::hash(&compressed).to_hex().to_string();
        let next_chunk_seq = chunk_seq + 1;
        let safe_sid = sanitize_session_dir_name(&session_id);
        let rel_path = format!(
            "blobs/transcripts/{}/{:06}-{}.jsonl.zst",
            safe_sid,
            next_chunk_seq,
            &full_hash[..16]
        );
        let abs_path = self.data_store_dir.join(&rel_path);
        fs::create_dir_all(abs_path.parent().expect("transcript chunk parent"))?;
        let tmp_path = abs_path.with_extension(format!("tmp-{}", ulid::Ulid::new()));
        fs::write(&tmp_path, &compressed)?;
        fs::rename(&tmp_path, &abs_path)?;

        let start_turn_index = turns[0].turn_index;
        let end_turn_index = turns[turns.len() - 1].turn_index;
        let chunk_id = format!(
            "tchk_{}",
            kernel_core::models::compute_revision(&[
                &session_id,
                &start_turn_index.to_string(),
                &end_turn_index.to_string(),
                &full_hash,
            ])
        );
        let first_ts = turns[0].timestamp.clone();
        let last_ts = turns[turns.len() - 1].timestamp.clone();
        let turn_count = turns.len() as i64;

        let op = OpPayload::TranscriptChunkRecorded {
            chunk_id: chunk_id.clone(),
            session_id: session_id.clone(),
            host: parsed.detected_host.clone(),
            workstream_id: resolved_ws_id,
            cwd: cwd.to_string(),
            repo_root: repo_root.to_string(),
            blob_rel_path: rel_path,
            blake3_hash: full_hash,
            start_turn_index,
            end_turn_index,
            turn_count,
            user_turn_count,
            signal_count,
            first_ts,
            last_ts,
            timestamp: now.clone(),
        };
        self.commit_ops(actor, None, vec![op])?;

        self.upsert_ingest_cursor(
            &source_str,
            &session_id,
            &parsed.detected_host,
            new_offset,
            new_line_count,
            parsed.next_turn_index,
            next_chunk_seq,
            file_size,
            &now)?;

        Ok(TranscriptIngestReport {
            session_id,
            host: parsed.detected_host,
            skipped: false,
            skip_reason: String::new(),
            new_turns: turn_count as usize,
            new_user_turns: user_turn_count as usize,
            new_signal_turns: signal_count as usize,
            byte_offset: new_offset,
            chunk_id: Some(chunk_id),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_ingest_cursor(
        &self,
        source_path: &str,
        session_id: &str,
        host: &str,
        byte_offset: i64,
        line_count: i64,
        next_turn_index: i64,
        chunk_seq: i64,
        file_size: i64,
        updated_at: &str,
    ) -> Result<()> {
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "INSERT INTO transcript_ingest_cursors(source_path, session_id, host, byte_offset,
                line_count, next_turn_index, chunk_seq, file_size, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(source_path) DO UPDATE SET
                session_id = excluded.session_id,
                host = excluded.host,
                byte_offset = excluded.byte_offset,
                line_count = excluded.line_count,
                next_turn_index = excluded.next_turn_index,
                chunk_seq = excluded.chunk_seq,
                file_size = excluded.file_size,
                updated_at = excluded.updated_at",
            params![
                source_path,
                session_id,
                host,
                byte_offset,
                line_count,
                next_turn_index,
                chunk_seq,
                file_size,
                updated_at,
            ])?;
        Ok(())
    }

    pub fn list_transcript_sessions(
        &self,
        host: Option<&str>,
        workstream_id: Option<&str>,
        undreamed_only: bool,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<TranscriptSessionSummary>, usize)> {
        let conn = self.open_read_conn()?;
        let mut where_sql = String::from("WHERE purged = 0");
        let mut base_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(h) = host.filter(|s| !s.is_empty() && *s != "all") {
            where_sql.push_str(" AND host = ?");
            base_params.push(h.to_string().into());
        }
        if let Some(ws_id) = workstream_id.filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND workstream_id = ?");
            base_params.push(ws_id.to_string().into());
        }
        if undreamed_only {
            where_sql.push_str(" AND turn_count > 0 AND dreamed_up_to_turn < (turn_count - 1)");
        }
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM transcript_sessions {}", where_sql),
            rusqlite::params_from_iter(base_params.clone()),
            map_i64_col0)?;
        let mut list_params = base_params;
        list_params.push((limit.clamp(1, 200) as i64).into());
        list_params.push((offset as i64).into());
        let mut stmt = conn.prepare(&format!(
            "SELECT session_id, scope_id, host, cwd, repo_root, workstream_id,
                    turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                    first_ts, last_ts, purged
             FROM transcript_sessions {} ORDER BY last_ts DESC, session_id DESC LIMIT ? OFFSET ?",
            where_sql
        ))?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(list_params),
            map_transcript_session_row)?;
        let items = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((items, total.max(0) as usize))
    }

    pub fn get_transcript_session(&self, session_id: &str) -> Result<Option<TranscriptSessionSummary>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT session_id, scope_id, host, cwd, repo_root, workstream_id,
                    turn_count, user_turn_count, signal_count, dreamed_up_to_turn,
                    first_ts, last_ts, purged
             FROM transcript_sessions WHERE session_id = ?1",
            [session_id],
            map_transcript_session_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn read_transcript_turns(
        &self,
        session_id: &str,
        from_turn: i64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurn>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT turn_id, session_id, workstream_id, host, turn_index, source_seq, role,
                    phase, timestamp, content, tool_calls_json, signal_tags_json, redacted, char_len
             FROM transcript_turns
             WHERE session_id = ?1 AND turn_index >= ?2
             ORDER BY turn_index ASC
             LIMIT ?3")?;
        let rows = stmt.query_map(
            params![session_id, from_turn.max(0), limit.clamp(1, 500) as i64],
            map_transcript_turn_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn list_undreamed_turns(&self, only_signaled: bool, limit: usize) -> Result<Vec<TranscriptTurn>> {
        let conn = self.open_read_conn()?;
        let sig_clause = if only_signaled {
            " AND t.signal_tags_json != '[]'"
        } else {
            ""
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT t.turn_id, t.session_id, t.workstream_id, t.host, t.turn_index, t.source_seq,
                    t.role, t.phase, t.timestamp, t.content, t.tool_calls_json, t.signal_tags_json,
                    t.redacted, t.char_len
             FROM transcript_turns t
             JOIN transcript_sessions s ON s.session_id = t.session_id
             WHERE s.purged = 0 AND t.turn_index > s.dreamed_up_to_turn{}
             ORDER BY t.timestamp DESC, t.turn_index DESC
             LIMIT ?1",
            sig_clause
        ))?;
        let rows = stmt.query_map([limit.clamp(1, 500) as i64], map_transcript_turn_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Return `(local_turn_count, max_local_turn_index)` for locally indexed turns of a session.
    /// `max_local_turn_index` is `-1` when no turns are indexed locally.
    pub fn local_indexed_turn_stats(&self, session_id: &str) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(turn_index), -1) FROM transcript_turns WHERE session_id = ?1",
            [session_id],
            map_i64_pair_row,
        )
        .map_err(Into::into)
    }

    pub fn list_transcript_remote_objects(
        &self,
        session_id: &str,
    ) -> Result<Vec<TranscriptRemoteObjectRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted
             FROM transcript_remote_objects
             WHERE session_id = ?1 AND deleted = 0
             ORDER BY destination_id ASC, remote_key ASC",
        )?;
        let rows = stmt.query_map([session_id], map_transcript_remote_object_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    /// Exact-chunk-ID lookup of legacy ephemeral `data_plane_uploads` entries for `session_id`
    /// (zero SQL `LIKE` wildcards, zero sanitized session directory collisions).
    pub fn list_legacy_transcript_upload_records(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, String, String, String, String, bool)>> {
        let conn = self.open_read_conn()?;
        let chunk_ids: std::collections::HashSet<String> = {
            let mut stmt = conn.prepare(
                "SELECT chunk_id FROM transcript_chunks WHERE session_id = ?1",
            )?;
            let rows = stmt.query_map([session_id], map_string_col0)?;
            rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?
        };
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT local_key, remote_key, blake3_hash, encrypted
             FROM data_plane_uploads
             WHERE kind = 'transcript_chunk'
             ORDER BY local_key ASC",
        )?;
        let rows = stmt.query_map([], map_upload_ledger_row)?;
        let raw_rows: Vec<(String, String, String, i64)> =
            rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (lk, rk, b3, enc) in raw_rows {
            let parts: Vec<&str> = lk.splitn(4, ':').collect();
            let matched = match parts.as_slice() {
                ["transcript", chk] if chunk_ids.contains(*chk) => Some(("", *chk)),
                ["transcript", dest, chk] | ["transcript", dest, chk, _]
                    if chunk_ids.contains(*chk) =>
                {
                    Some((*dest, *chk))
                }
                _ => None,
            };
            if let Some((dest, chk)) = matched {
                let dest_s = dest.to_string();
                let chk_s = chk.to_string();
                out.push((lk, dest_s, chk_s, rk, b3, enc != 0));
            }
        }
        Ok(out)
    }

    pub fn delete_data_plane_upload_key(&self, local_key: &str) -> Result<()> {
        let ws = self.writer.lock().expect("writer mutex");
        ws.conn.execute(
            "DELETE FROM data_plane_uploads WHERE local_key = ?1",
            [local_key],
        )?;
        Ok(())
    }

    pub fn purge_transcript_session(&self, session_id: &str, actor: ActorRef) -> Result<usize> {
        let existing_safe_files: Vec<PathBuf> = {
            let conn = self.open_read_conn()?;
            let mut stmt = conn.prepare(
                "SELECT blob_rel_path FROM transcript_chunks WHERE session_id = ?1",
            )?;
            let rows = stmt.query_map([session_id], map_string_col0)?;
            let rels: Vec<String> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            rels.into_iter()
                .filter_map(|rel| crate::apply::safe_transcript_blob_path(&self.data_store_dir, &rel))
                .filter(|p| p.exists())
                .collect()
        };
        // Persist durable purge tombstone FIRST; commit_ops executes deferred file unlinks only after
        // both WAL append and SQLite commit succeed.
        self.commit_ops(
            actor,
            None,
            vec![OpPayload::TranscriptSessionPurged {
                session_id: session_id.to_string(),
                timestamp: now_utc_rfc3339(),
            }],
        )?;
        {
            let ws = self.writer.lock().expect("writer mutex");
            let _ = ws.conn.execute(
                "DELETE FROM transcript_ingest_cursors WHERE session_id = ?1",
                [session_id],
            );
        }
        let removed_files = existing_safe_files.iter().filter(|p| !p.exists()).count();
        Ok(removed_files)
    }

    pub fn list_dream_runs(&self, limit: usize) -> Result<Vec<DreamRun>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs ORDER BY started_at DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit.clamp(1, 100) as i64], map_dream_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn get_dream_run(&self, run_id: &str) -> Result<Option<DreamRun>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs WHERE run_id = ?1",
            [run_id],
            map_dream_run_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_active_dream_lease(&self, now_iso: &str) -> Result<Option<DreamRun>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT run_id, scope_id, mode, status, executor, lease_expires_at,
                    sessions_covered_json, session_watermarks_json, turns_scanned, proposals_created, notes,
                    started_at, completed_at
             FROM dream_runs
             WHERE status = 'running' AND lease_expires_at > ?1
             ORDER BY started_at DESC LIMIT 1",
            [now_iso],
            map_dream_run_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_hydrated_cache_entry(&self, cache_key: &str) -> Result<Option<HydratedCacheEntry>> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT cache_key, asset_id, source_url, bucket, object_key, etag,
                    rel_path, byte_size, pinned, created_at, last_accessed_at
             FROM hydrated_cache_entries WHERE cache_key = ?1",
            [cache_key],
            map_hydrated_cache_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_hydrated_cache_entry(&self, entry: &HydratedCacheEntry) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "INSERT INTO hydrated_cache_entries(
                cache_key, asset_id, source_url, bucket, object_key, etag,
                rel_path, byte_size, pinned, created_at, last_accessed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(cache_key) DO UPDATE SET
                asset_id = CASE WHEN excluded.asset_id != '' THEN excluded.asset_id ELSE hydrated_cache_entries.asset_id END,
                source_url = excluded.source_url,
                bucket = excluded.bucket,
                object_key = excluded.object_key,
                etag = excluded.etag,
                rel_path = excluded.rel_path,
                byte_size = excluded.byte_size,
                pinned = CASE WHEN hydrated_cache_entries.pinned = 1 THEN 1 ELSE excluded.pinned END,
                last_accessed_at = excluded.last_accessed_at",
            params![
                entry.cache_key,
                entry.asset_id,
                entry.source_url,
                entry.bucket,
                entry.object_key,
                entry.etag,
                entry.rel_path,
                entry.byte_size,
                i64::from(entry.pinned),
                entry.created_at,
                entry.last_accessed_at,
            ])?;
        Ok(())
    }

    pub fn touch_hydrated_cache_entry(&self, cache_key: &str, accessed_at: &str) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "UPDATE hydrated_cache_entries SET last_accessed_at = ?2 WHERE cache_key = ?1",
            params![cache_key, accessed_at])?;
        Ok(())
    }

    pub fn remove_hydrated_cache_entry(&self, cache_key: &str) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
            [cache_key])?;
        Ok(())
    }

    pub fn list_hydrated_cache_entries(&self) -> Result<Vec<HydratedCacheEntry>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT cache_key, asset_id, source_url, bucket, object_key, etag,
                    rel_path, byte_size, pinned, created_at, last_accessed_at
             FROM hydrated_cache_entries
             ORDER BY pinned DESC, last_accessed_at DESC, cache_key ASC")?;
        let rows = stmt.query_map([], map_hydrated_cache_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn set_hydrated_cache_pin(&self, key_or_asset: &str, pinned: bool) -> Result<usize> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        let affected = ws.conn.execute(
            "UPDATE hydrated_cache_entries SET pinned = ?2
             WHERE cache_key = ?1 OR asset_id = ?1",
            params![key_or_asset, i64::from(pinned)])?;
        Ok(affected)
    }

    /// Evict unpinned L3 cache entries (oldest `last_accessed_at` first) until total cache
    /// bytes fit within `max_bytes`, or evict all unpinned entries when `force_unpinned` is true.
    /// Returns evicted `(rel_path, byte_size)` tuples so the caller can unlink disk files.
    pub fn evict_unpinned_cache_entries(
        &self,
        max_bytes: u64,
        force_unpinned: bool,
    ) -> Result<Vec<(String, i64)>> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        let mut total_bytes: i64 = ws.conn.query_row(
            "SELECT COALESCE(SUM(byte_size), 0) FROM hydrated_cache_entries",
            [],
            map_i64_col0)?;
        if !force_unpinned && total_bytes <= max_bytes as i64 {
            return Ok(Vec::new());
        }
        let mut stmt = ws.conn.prepare(
            "SELECT cache_key, rel_path, byte_size
             FROM hydrated_cache_entries
             WHERE pinned = 0
             ORDER BY last_accessed_at ASC, created_at ASC, cache_key ASC")?;
        let mapped = stmt.query_map([], map_cache_evict_row)?;
        let candidates: Vec<(String, String, i64)> =
            mapped.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut evicted = Vec::new();
        for (cache_key, rel_path, byte_size) in candidates {
            if !force_unpinned && total_bytes <= max_bytes as i64 {
                break;
            }
            ws.conn.execute(
                "DELETE FROM hydrated_cache_entries WHERE cache_key = ?1",
                [&cache_key])?;
            total_bytes = (total_bytes - byte_size).max(0);
            evicted.push((rel_path, byte_size));
        }
        Ok(evicted)
    }

    pub fn list_transcript_chunks_for_sync(&self) -> Result<Vec<TranscriptChunkSyncRecord>> {
        let conn = self.open_read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT c.chunk_id, c.session_id, c.blob_rel_path, c.blake3_hash, c.indexed_local
             FROM transcript_chunks c
             JOIN transcript_sessions s ON s.session_id = c.session_id
             WHERE s.purged = 0
             ORDER BY c.created_at ASC, c.chunk_id ASC")?;
        let rows = stmt.query_map([], map_transcript_chunk_sync_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
    }

    pub fn is_data_plane_uploaded(&self, local_key: &str) -> Result<bool> {
        let conn = self.open_read_conn()?;
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM data_plane_uploads WHERE local_key = ?1",
            [local_key],
            map_i64_col0)?;
        Ok(cnt > 0)
    }

    pub fn record_data_plane_upload(
        &self,
        local_key: &str,
        remote_key: &str,
        kind: &str,
        blake3_hash: &str,
        byte_size: i64,
        encrypted: bool,
    ) -> Result<()> {
        let ws = self.writer.lock().expect("store writer mutex poisoned");
        ws.conn.execute(
            "INSERT OR REPLACE INTO data_plane_uploads(
                local_key, remote_key, kind, blake3_hash, byte_size, encrypted, uploaded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                local_key,
                remote_key,
                kind,
                blake3_hash,
                byte_size,
                i64::from(encrypted),
                now_utc_rfc3339(),
            ])?;
        Ok(())
    }

    pub fn count_data_plane_uploads(&self) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM data_plane_uploads",
            [],
            map_i64_pair_row,
        )
        .map_err(Into::into)
    }

    pub fn count_data_plane_uploads_for_destination(&self, dest_id: &str) -> Result<(i64, i64)> {
        let conn = self.open_read_conn()?;
        let pat = format!("%:{}:%", dest_id);
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM data_plane_uploads WHERE local_key LIKE ?1",
            [pat],
            map_i64_pair_row,
        )
        .map_err(Into::into)
    }

    /// Hydrate a remote transcript chunk locally after verifying its BLAKE3 digest,
    /// persisting the compressed chunk blob to `store/blobs/transcripts/...`,
    /// indexing all turns + FTS5 rows, and flipping `transcript_chunks.indexed_local = 1`.
    pub fn hydrate_local_transcript_chunk(
        &self,
        chunk_id: &str,
        blob_rel_path: &str,
        expected_blake3: &str,
        compressed_bytes: &[u8],
    ) -> Result<usize> {
        let Some(blob_path) =
            crate::apply::safe_transcript_blob_path(&self.data_store_dir, blob_rel_path)
        else {
            return Err(anyhow!(
                "invalid transcript blob_rel_path: {}",
                blob_rel_path
            ));
        };
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let tx = ws.conn.transaction()?;
        let turn_ids = index_transcript_chunk_bytes(&tx, compressed_bytes, expected_blake3)?;
        fs::create_dir_all(blob_path.parent().expect("transcript blob parent"))?;
        let tmp = blob_path.with_extension("tmp");
        fs::write(&tmp, compressed_bytes)?;
        fs::rename(&tmp, &blob_path)?;
        for turn_id in &turn_ids {
            reindex_transcript_turn_fts(&tx, turn_id)?;
        }
        tx.execute(
            "UPDATE transcript_chunks SET indexed_local = 1 WHERE chunk_id = ?1",
            [chunk_id])?;
        tx.commit()?;
        Ok(turn_ids.len())
    }

    pub fn table_counts(&self) -> Result<BTreeMap<String, i64>> {
        let conn = self.open_read_conn()?;
        collect_table_counts(&conn)
    }

    /// Automated Golden Invariant check:
    /// 1. Verify BLAKE3 hashes of every sealed `.seg.zst`.
    /// 2. Replay all ops into a fresh temporary SQLite DB.
    /// 3. Compare exact row counts across every table against live `cache/index.db`.
    /// 4. Check for dangling active `load_next` edges.
    pub fn doctor_verify(&self) -> Result<DoctorReport> {
        let mut temp_conn = Connection::open_in_memory()?;
        configure_and_init(&temp_conn)?;
        let (snap_opt, sealed_segments, total_ops_replayed) =
            rebuild_conn_from_snapshot_or_oplog(
                &mut temp_conn,
                &self.store_dir,
                &self.data_store_dir,
                None)?;

        let live_conn = self.open_read_conn()?;
        let live_counts = collect_table_counts(&live_conn)?;
        let rebuilt_counts = collect_table_counts(&temp_conn)?;
        let mut mismatches = Vec::new();
        for (tbl, live_val) in &live_counts {
            let reb_val = rebuilt_counts.get(tbl).copied().unwrap_or(-1);
            if *live_val != reb_val {
                mismatches.push(format!("{}: live={} rebuilt={}", tbl, live_val, reb_val));
            }
        }
        let content_mismatches =
            crate::replay_guard::diff_control_plane_state(&live_conn, &temp_conn, true)?;

        let graph = self.graph();
        let mut dangling = Vec::new();
        for (k, node) in &graph.nodes_by_key {
            if node.status != "active" {
                continue;
            }
            for child in &node.load_next {
                if !graph.nodes_by_key.contains_key(child) {
                    dangling.push(format!("{} -> {}", k, child));
                }
            }
        }

        let (snapshot_id, snapshot_chunks) = match snap_opt {
            Some(m) => (Some(m.snapshot_id), m.chunks.len()),
            None => (None, 0),
        };

        Ok(DoctorReport {
            ok: mismatches.is_empty() && content_mismatches.is_empty(),
            sealed_segments,
            total_ops_replayed,
            snapshot_id,
            snapshot_chunks,
            live_counts,
            rebuilt_counts,
            count_mismatches: mismatches,
            content_mismatches,
            dangling_active_load_next: dangling,
        })
    }

    pub fn latest_local_snapshot(&self) -> Result<Option<SnapshotManifest>> {
        SnapshotManager::load_latest_local_manifest(&self.store_dir)
    }

    pub fn applied_frontier(&self) -> Result<BTreeMap<String, u64>> {
        let conn = self.open_read_conn()?;
        let mut frontier = read_meta_frontier(&conn)?;
        if let Some(manifest) = SnapshotManager::load_latest_local_manifest(&self.store_dir)? {
            for (rep, seq) in manifest.covered_frontier {
                let cur = frontier.entry(rep).or_insert(0);
                *cur = (*cur).max(seq);
            }
        }
        for (rep, seq) in applied_segments_frontier(&conn)? {
            let cur = frontier.entry(rep).or_insert(0);
            *cur = (*cur).max(seq);
        }
        Ok(frontier)
    }

    pub fn compact_local(
        &self,
        retention_days: u32,
        prune_local_segments: bool,
    ) -> Result<(SnapshotManifest, LocalCompactReport)> {
        self.compact_local_with_chunk_limit(
            retention_days,
            prune_local_segments,
            MAX_RAW_CHUNK_BYTES,
        )
    }

    pub fn compact_local_with_chunk_limit(
        &self,
        retention_days: u32,
        prune_local_segments: bool,
        max_raw_chunk_bytes: usize,
    ) -> Result<(SnapshotManifest, LocalCompactReport)> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let _ = seal_wal_and_mark_applied(&mut ws, &self.store_dir)?;
        let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &self.store_dir)?;
        let unapplied_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        let _ = apply_segment_paths_locked(
            &mut ws,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            &self.graph,
            &unapplied_paths,
        )?;
        let (covered_frontier, max_hlc) = compute_compaction_inputs(&ws.conn, &self.store_dir)?;
        let prune_at = chrono::Utc::now();

        let (manifest, expired_rows_pruned) = {
            let tx = ws.conn.transaction()?;
            let expired =
                SnapshotManager::prune_expired_rows_in_conn(&tx, retention_days, prune_at)?;
            let manifest = SnapshotManager::write_staged_local_snapshot(
                &tx,
                &self.store_dir,
                covered_frontier,
                max_hlc,
                max_raw_chunk_bytes,
            )?;
            persist_snapshot_meta_in_tx(&tx, &manifest)?;
            if let Err(err) =
                SnapshotManager::activate_local_snapshot(&self.store_dir, &manifest.snapshot_id)
            {
                SnapshotManager::remove_staged_manifest(&self.store_dir, &manifest.snapshot_id);
                return Err(err);
            }
            tx.commit()?;
            (manifest, expired)
        };

        let report = finalize_local_snapshot_commit(
            &self.store_dir,
            &ws.conn,
            &self.graph,
            &manifest,
            expired_rows_pruned,
            prune_local_segments,
        )?;
        Ok((manifest, report))
    }

    /// Stage a chunked snapshot on disk without mutating live SQLite or `snapshots/latest.json`.
    /// Used by remote compaction so a failed remote push never poisons the local snapshot pointer.
    pub fn stage_local_snapshot(&self, retention_days: u32) -> Result<StagedLocalSnapshot> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let _ = seal_wal_and_mark_applied(&mut ws, &self.store_dir)?;
        let unapplied = list_unapplied_local_segments_in_conn(&ws.conn, &self.store_dir)?;
        let unapplied_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        let _ = apply_segment_paths_locked(
            &mut ws,
            &self.store_dir,
            &self.data_store_dir,
            &self.clock,
            &self.graph,
            &unapplied_paths,
        )?;
        let (covered_frontier, max_hlc) = compute_compaction_inputs(&ws.conn, &self.store_dir)?;
        let prune_at = chrono::Utc::now();
        let tx = ws.conn.transaction()?;
        let _ = SnapshotManager::prune_expired_rows_in_conn(&tx, retention_days, prune_at)?;
        let manifest = SnapshotManager::write_staged_local_snapshot(
            &tx,
            &self.store_dir,
            covered_frontier,
            max_hlc,
            MAX_RAW_CHUNK_BYTES,
        )?;
        tx.rollback()?;
        Ok(StagedLocalSnapshot {
            manifest,
            retention_days,
            prune_at,
        })
    }

    /// Commit a previously staged snapshot locally after its remote upload succeeds.
    pub fn activate_staged_snapshot(
        &self,
        staged: &StagedLocalSnapshot,
    ) -> Result<LocalCompactReport> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let expired_rows_pruned = {
            let tx = ws.conn.transaction()?;
            let expired = SnapshotManager::prune_expired_rows_in_conn(
                &tx,
                staged.retention_days,
                staged.prune_at,
            )?;
            persist_snapshot_meta_in_tx(&tx, &staged.manifest)?;
            SnapshotManager::activate_local_snapshot(
                &self.store_dir,
                &staged.manifest.snapshot_id,
            )?;
            tx.commit()?;
            expired
        };
        finalize_local_snapshot_commit(
            &self.store_dir,
            &ws.conn,
            &self.graph,
            &staged.manifest,
            expired_rows_pruned,
            true,
        )
    }

    pub fn abort_staged_snapshot(&self, snapshot_id: &str) {
        SnapshotManager::remove_staged_manifest(&self.store_dir, snapshot_id);
    }

    /// Atomically install a remote chunked snapshot into a shadow SQLite DB, replay all uncovered
    /// local & remote tail segments + `current.wal`, rebuild FTS5 + MemoryGraph, and swap live `index.db`.
    /// Stages chunks/manifest first and activates `snapshots/latest.json` only after full shadow verification.
    pub fn restore_from_remote_snapshot(
        &self,
        manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let prev_snapshot_id = SnapshotManager::load_latest_local_manifest(&self.store_dir)?
            .map(|m| m.snapshot_id);
        SnapshotManager::stage_remote_snapshot_locally(&self.store_dir, manifest, chunks)?;

        let shadow_path = self
            .cache_dir
            .join(format!("index.db.restore-{}", ulid::Ulid::new()));
        let (rows_loaded, tail_segments_replayed, tail_ops_applied, rebuilt_graph) =
            match build_shadow_restore_db(
                &shadow_path,
                &self.store_dir,
                &self.data_store_dir,
                &self.clock,
                manifest,
            ) {
                Ok(built) => built,
                Err(err) => {
                    cleanup_failed_restore_stage(
                        &self.store_dir,
                        &shadow_path,
                        prev_snapshot_id.as_deref(),
                        &manifest.snapshot_id,
                    );
                    return Err(err);
                }
            };

        activate_and_swap_shadow_db(
            &mut ws,
            &self.store_dir,
            &self.cache_dir,
            &self.index_db_path,
            &shadow_path,
            prev_snapshot_id.as_deref(),
            manifest,
            rebuilt_graph,
            &self.graph,
            prune_covered_local,
        )?;

        Ok(SnapshotRestoreReport {
            snapshot_id: manifest.snapshot_id.clone(),
            chunks_loaded: manifest.chunks.len(),
            rows_loaded,
            tail_segments_replayed,
            tail_ops_applied,
        })
    }

    /// Reconcile an incoming remote snapshot with a divergent local compacted snapshot so
    /// unpublished local compacted rows are preserved rather than wiped during bootstrap.
    /// Builds a merged shadow DB (`local_manifest` + LWW merge of `remote_manifest` + uncovered tails + WAL),
    /// writes a fresh merged local snapshot covering the union frontier, and atomically swaps live `index.db`.
    pub fn merge_remote_snapshot(
        &self,
        remote_manifest: &SnapshotManifest,
        chunks: &[(String, Vec<u8>)],
        local_manifest: &SnapshotManifest,
        prune_covered_local: bool,
    ) -> Result<SnapshotRestoreReport> {
        let mut ws = self.writer.lock().expect("store writer mutex poisoned");
        let prev_snapshot_id = SnapshotManager::load_latest_local_manifest(&self.store_dir)?
            .map(|m| m.snapshot_id);
        SnapshotManager::stage_remote_snapshot_locally(&self.store_dir, remote_manifest, chunks)?;

        let shadow_path = self
            .cache_dir
            .join(format!("index.db.merge-{}", ulid::Ulid::new()));
        let (merged_manifest, rows_loaded, tail_segments_replayed, tail_ops_applied, rebuilt_graph) =
            match build_shadow_merge_db(
                &shadow_path,
                &self.store_dir,
                &self.data_store_dir,
                &self.clock,
                local_manifest,
                remote_manifest,
            ) {
                Ok(built) => built,
                Err(err) => {
                    cleanup_failed_restore_stage(
                        &self.store_dir,
                        &shadow_path,
                        prev_snapshot_id.as_deref(),
                        &remote_manifest.snapshot_id,
                    );
                    return Err(err);
                }
            };

        SnapshotManager::remove_staged_manifest(&self.store_dir, &remote_manifest.snapshot_id);

        activate_and_swap_shadow_db(
            &mut ws,
            &self.store_dir,
            &self.cache_dir,
            &self.index_db_path,
            &shadow_path,
            prev_snapshot_id.as_deref(),
            &merged_manifest,
            rebuilt_graph,
            &self.graph,
            prune_covered_local,
        )?;

        Ok(SnapshotRestoreReport {
            snapshot_id: merged_manifest.snapshot_id,
            chunks_loaded: remote_manifest.chunks.len(),
            rows_loaded,
            tail_segments_replayed,
            tail_ops_applied,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionTarget {
    Memory(String),
    Workstream(String),
    Todo(String),
    DailyNote(String),
}

#[derive(Debug, Clone)]
pub struct RevisionCheck {
    pub target: RevisionTarget,
    pub expected_revision: String,
}

#[derive(Debug, Clone)]
pub struct RevisionConflictError {
    pub expected: String,
    pub actual: String,
}

impl std::fmt::Display for RevisionConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "revision conflict: expected '{}', actual '{}'",
            self.expected, self.actual
        )
    }
}

impl std::error::Error for RevisionConflictError {}

fn verify_revision_in_tx(tx: &rusqlite::Transaction<'_>, chk: &RevisionCheck) -> Result<()> {
    let actual: Option<String> = match &chk.target {
        RevisionTarget::Memory(id_or_key) => tx
            .query_row(
                "SELECT revision FROM memories WHERE (id = ?1 OR key = ?1) AND deleted = 0 LIMIT 1",
                [id_or_key],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::Workstream(id_or_slug) => tx
            .query_row(
                "SELECT revision FROM workstreams WHERE (id = ?1 OR slug = ?1) AND deleted = 0 LIMIT 1",
                [id_or_slug],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::Todo(id) => tx
            .query_row(
                "SELECT revision FROM todos WHERE id = ?1 AND deleted = 0 LIMIT 1",
                [id],
                map_string_col0,
            )
            .optional()?,
        RevisionTarget::DailyNote(date) => tx
            .query_row(
                "SELECT revision FROM daily_notes WHERE date = ?1 LIMIT 1",
                [date],
                map_string_col0,
            )
            .optional()?,
    };
    let actual_rev = actual.unwrap_or_default();
    if actual_rev != chk.expected_revision {
        return Err(anyhow::Error::new(RevisionConflictError {
            expected: chk.expected_revision.clone(),
            actual: actual_rev,
        }));
    }
    Ok(())
}

fn copy_machine_local_tables(src: &Connection, shadow_path: &Path) -> Result<()> {
    let mut dst = Connection::open(shadow_path).context("open shadow db for local table migration")?;
    configure_and_init(&dst)?;
    let tx = dst.transaction()?;
    for &tbl in crate::replay_guard::MACHINE_LOCAL_EPHEMERAL_TABLES {
        let mut col_stmt = src.prepare(&format!("PRAGMA table_info(\"{}\")", tbl))?;
        let col_rows = col_stmt.query_map([], |r| r.get::<_, String>(1))?;
        let cols: Vec<String> = col_rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let col_list = cols
            .iter()
            .map(|c| format!("\"{}\"", c))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (1..=cols.len())
            .map(|i| format!("?{}", i))
            .collect::<Vec<_>>()
            .join(", ");
        let select_sql = format!("SELECT {} FROM \"{}\"", col_list, tbl);
        let insert_sql = format!(
            "INSERT OR REPLACE INTO \"{}\" ({}) VALUES ({})",
            tbl, col_list, placeholders
        );
        let mut rstmt = src.prepare(&select_sql)?;
        let mut wstmt = tx.prepare(&insert_sql)?;
        let mut rows = rstmt.query([])?;
        while let Some(row) = rows.next()? {
            let mut vals = Vec::with_capacity(cols.len());
            for i in 0..cols.len() {
                vals.push(rusqlite::types::Value::from(row.get_ref(i)?));
            }
            wstmt.execute(rusqlite::params_from_iter(vals))?;
        }
    }
    tx.commit()?;
    let _ = dst.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn activate_and_swap_shadow_db(
    ws: &mut WriteState,
    store_dir: &Path,
    cache_dir: &Path,
    index_db_path: &Path,
    shadow_path: &Path,
    prev_snapshot_id: Option<&str>,
    manifest: &SnapshotManifest,
    rebuilt_graph: MemoryGraph,
    graph: &ArcSwap<MemoryGraph>,
    prune_covered_local: bool,
) -> Result<()> {
    // Preserve all 7 machine-local ephemeral tables BEFORE activating the new snapshot pointer,
    // so any SQLite/disk failure here leaves `latest.json` and the live DB completely unchanged.
    if let Err(err) = copy_machine_local_tables(&ws.conn, shadow_path)
        .and_then(|()| SnapshotManager::activate_local_snapshot(store_dir, &manifest.snapshot_id))
    {
        cleanup_failed_restore_stage(
            store_dir,
            shadow_path,
            prev_snapshot_id,
            &manifest.snapshot_id,
        );
        return Err(err);
    }

    let _ = ws.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    #[cfg(windows)]
    {
        // Windows requires closing open handles to index.db before renaming over it;
        // reopen the original index.db if rename fails so ws.conn is never left on an empty memory DB.
        let old_conn = std::mem::replace(&mut ws.conn, Connection::open_in_memory()?);
        drop(old_conn);
        if let Err(err) = fs::rename(shadow_path, index_db_path) {
            rollback_snapshot_pointer(store_dir, prev_snapshot_id);
            cleanup_failed_restore_stage(
                store_dir,
                shadow_path,
                prev_snapshot_id,
                &manifest.snapshot_id,
            );
            if let Ok(reopened) = Connection::open(index_db_path) {
                let _ = configure_and_init(&reopened);
                ws.conn = reopened;
            }
            return Err(err).context("rename shadow restore db into index.db");
        }
    }
    #[cfg(not(windows))]
    {
        // On Unix, keep ws.conn open across rename so a failed rename (e.g. immutable/read-only file)
        // never closes or downgrades the live writable handle.
        if let Err(err) = fs::rename(shadow_path, index_db_path) {
            rollback_snapshot_pointer(store_dir, prev_snapshot_id);
            cleanup_failed_restore_stage(
                store_dir,
                shadow_path,
                prev_snapshot_id,
                &manifest.snapshot_id,
            );
            return Err(err).context("rename shadow restore db into index.db");
        }
        let old_conn = std::mem::replace(&mut ws.conn, Connection::open_in_memory()?);
        drop(old_conn);
    }
    let _ = fs::remove_file(cache_dir.join("index.db-wal"));
    let _ = fs::remove_file(cache_dir.join("index.db-shm"));
    let new_conn = Connection::open(index_db_path).context("reopen swapped index.db")?;
    configure_and_init(&new_conn)?;
    ws.conn = new_conn;
    graph.store(Arc::new(rebuilt_graph));

    if prune_covered_local {
        let _ = OpLogManager::prune_covered_segments_with_warnings(
            store_dir,
            &manifest.covered_frontier,
        )?;
        let _ = SnapshotManager::gc_old_local_snapshots_with_warnings(
            store_dir,
            &manifest.snapshot_id,
        )?;
    }
    persist_sealed_fingerprint(store_dir, &ws.conn)?;
    Ok(())
}

fn build_shadow_merge_db(
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    local_manifest: &SnapshotManifest,
    remote_manifest: &SnapshotManifest,
) -> Result<(SnapshotManifest, usize, usize, usize, MemoryGraph)> {
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow merge db")?;
    configure_and_init(&shadow_conn)?;

    for h in local_manifest.max_hlc.iter().chain(remote_manifest.max_hlc.iter()) {
        clock.observe(h);
    }

    let mut merged_frontier = local_manifest.covered_frontier.clone();
    for (rep, &seq) in &remote_manifest.covered_frontier {
        let cur = merged_frontier.entry(rep.clone()).or_insert(0);
        *cur = (*cur).max(seq);
    }
    let uncovered = OpLogManager::list_uncovered_segments(store_dir, &merged_frontier)?;
    let seg_paths: Vec<PathBuf> = uncovered.iter().map(|s| s.path.clone()).collect();
    let mut seg_ops = OpLogManager::read_segments(&seg_paths)?;
    seg_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let wal_ops = OpLogManager::read_wal_only(store_dir)?;
    for env in seg_ops.iter().chain(wal_ops.iter()) {
        clock.observe(&env.hlc);
    }
    for seg in &uncovered {
        let seq = crate::oplog::extract_seq_from_seg_name(&seg.filename).unwrap_or(0);
        let cur = merged_frontier.entry(seg.replica_id.clone()).or_insert(0);
        *cur = (*cur).max(seq);
    }

    let (merged_manifest, rows_loaded) = {
        let tx = shadow_conn.transaction()?;
        let local_rows = SnapshotManager::restore_snapshot_in_tx(
            &tx,
            store_dir,
            Some(data_store_dir),
            local_manifest,
        )?;
        let remote_rows = SnapshotManager::merge_snapshot_in_tx(
            &tx,
            store_dir,
            Some(data_store_dir),
            remote_manifest,
        )?;
        let purge_seg = apply_ops_batch_in_tx_with_store(&tx, &seg_ops, Some(data_store_dir))?;
        let db_max_hlc = SnapshotManager::query_max_applied_hlc(&tx)?;
        let max_hlc = [
            local_manifest.max_hlc.clone(),
            remote_manifest.max_hlc.clone(),
            db_max_hlc,
        ]
        .into_iter()
        .flatten()
        .max();
        let merged = SnapshotManager::write_staged_local_snapshot(
            &tx,
            store_dir,
            merged_frontier,
            max_hlc,
            MAX_RAW_CHUNK_BYTES,
        )?;
        let purge_wal = apply_ops_batch_in_tx_with_store(&tx, &wal_ops, Some(data_store_dir))?;
        persist_snapshot_meta_in_tx(&tx, &merged)?;
        tx.commit()?;
        purge_seg.execute();
        purge_wal.execute();
        (merged, local_rows + remote_rows)
    };

    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    shadow_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    drop(shadow_conn);
    Ok((
        merged_manifest,
        rows_loaded,
        seg_paths.len(),
        seg_ops.len() + wal_ops.len(),
        rebuilt_graph,
    ))
}

fn build_shadow_restore_db(
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    manifest: &SnapshotManifest,
) -> Result<(usize, usize, usize, MemoryGraph)> {
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow restore db")?;
    configure_and_init(&shadow_conn)?;

    if let Some(ref h) = manifest.max_hlc {
        clock.observe(h);
    }
    let uncovered = OpLogManager::list_uncovered_segments(store_dir, &manifest.covered_frontier)?;
    let seg_paths: Vec<PathBuf> = uncovered.iter().map(|s| s.path.clone()).collect();
    let mut tail_ops = OpLogManager::read_segments(&seg_paths)?;
    tail_ops.extend(OpLogManager::read_wal_only(store_dir)?);
    tail_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    for env in &tail_ops {
        clock.observe(&env.hlc);
    }

    let rows_loaded = {
        let tx = shadow_conn.transaction()?;
        let rows = SnapshotManager::restore_snapshot_in_tx(
            &tx,
            store_dir,
            Some(data_store_dir),
            manifest,
        )?;
        let purge_tail = if !tail_ops.is_empty() {
            apply_ops_batch_in_tx_with_store(&tx, &tail_ops, Some(data_store_dir))?
        } else {
            Default::default()
        };
        persist_snapshot_meta_in_tx(&tx, manifest)?;
        record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        tx.commit()?;
        purge_tail.execute();
        rows
    };

    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    shadow_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    drop(shadow_conn);
    Ok((rows_loaded, uncovered.len(), tail_ops.len(), rebuilt_graph))
}

fn cleanup_failed_restore_stage(
    store_dir: &Path,
    shadow_path: &Path,
    prev_snapshot_id: Option<&str>,
    staged_snapshot_id: &str,
) {
    let _ = fs::remove_file(shadow_path);
    let _ = fs::remove_file(format!("{}-wal", shadow_path.display()));
    let _ = fs::remove_file(format!("{}-shm", shadow_path.display()));
    if prev_snapshot_id != Some(staged_snapshot_id) {
        SnapshotManager::remove_staged_manifest(store_dir, staged_snapshot_id);
    }
}

fn rollback_snapshot_pointer(store_dir: &Path, prev_snapshot_id: Option<&str>) {
    match prev_snapshot_id {
        Some(prev) => {
            let _ = SnapshotManager::activate_local_snapshot(store_dir, prev);
        }
        None => {
            let _ = fs::remove_file(SnapshotManager::latest_pointer_path(store_dir));
        }
    }
}

fn seal_wal_and_mark_applied(ws: &mut WriteState, store_dir: &Path) -> Result<Option<PathBuf>> {
    let sealed = ws.oplog.seal_wal()?;
    if let Some(ref seg_path) = sealed {
        record_applied_segment_paths(&ws.conn, store_dir, std::slice::from_ref(seg_path))?;
        persist_sealed_fingerprint(store_dir, &ws.conn)?;
    }
    Ok(sealed)
}

fn op_affects_graph(payload: &OpPayload) -> bool {
    matches!(
        payload,
        OpPayload::MemoryUpsert { .. }
            | OpPayload::MemorySetAdd { .. }
            | OpPayload::MemorySetRemove { .. }
            | OpPayload::EdgeAdd { .. }
            | OpPayload::EdgeRemove { .. }
            | OpPayload::ScopeMerged { .. }
            | OpPayload::EvalCaseUpsert { .. }
            | OpPayload::RecallTraceUpsert { .. }
            | OpPayload::AssetUpsert { .. }
            | OpPayload::AssetDelete { .. }
    )
}

fn apply_segment_paths_locked(
    ws: &mut WriteState,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    graph: &ArcSwap<MemoryGraph>,
    seg_paths: &[PathBuf],
) -> Result<RemoteIngestReport> {
    if seg_paths.is_empty() {
        return Ok(RemoteIngestReport::default());
    }
    let ops = OpLogManager::read_segments(seg_paths)?;
    let mut graph_changed = false;
    for env in &ops {
        clock.observe(&env.hlc);
        if op_affects_graph(&env.payload) {
            graph_changed = true;
        }
    }
    let tx = ws.conn.transaction()?;
    let purge_plan = apply_ops_batch_in_tx_with_store(&tx, &ops, Some(data_store_dir))?;
    record_applied_segment_paths(&tx, store_dir, seg_paths)?;
    tx.commit()?;
    purge_plan.execute();
    persist_sealed_fingerprint(store_dir, &ws.conn)?;
    if graph_changed {
        let rebuilt = MemoryGraph::build_from_db(&ws.conn)?;
        graph.store(Arc::new(rebuilt));
    }
    Ok(RemoteIngestReport {
        segments_ingested: seg_paths.len(),
        ops_applied: ops.len(),
        graph_changed,
    })
}

fn segment_rel_key(store_dir: &Path, seg_path: &Path) -> Option<String> {
    let rel = seg_path.strip_prefix(store_dir.join("ops")).ok()?;
    let rep = rel.parent()?.file_name()?.to_str()?;
    let fname = rel.file_name()?.to_str()?;
    Some(format!("{rep}/{fname}"))
}

fn read_applied_segments(conn: &Connection) -> Result<Option<BTreeSet<String>>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta_state WHERE key = 'applied_segments'",
            [],
            map_string_col0,
        )
        .optional()?;
    match raw {
        Some(s) => Ok(Some(
            serde_json::from_str::<BTreeSet<String>>(&s)
                .context("parse meta_state applied_segments")?,
        )),
        None => Ok(None),
    }
}

fn write_applied_segments(conn: &Connection, applied: &BTreeSet<String>) -> Result<()> {
    let json = serde_json::to_string(applied)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('applied_segments', ?1)",
        [&json],
    )?;
    Ok(())
}

fn record_applied_segment_paths(
    conn: &Connection,
    store_dir: &Path,
    seg_paths: &[PathBuf],
) -> Result<()> {
    let mut applied = read_applied_segments(conn)?.unwrap_or_default();
    for path in seg_paths {
        if let Some(key) = segment_rel_key(store_dir, path) {
            applied.insert(key);
        }
    }
    write_applied_segments(conn, &applied)
}

fn sync_applied_segments_from_disk(conn: &Connection, store_dir: &Path) -> Result<()> {
    let applied: BTreeSet<String> = OpLogManager::list_sealed_segments(store_dir)?
        .into_iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect();
    write_applied_segments(conn, &applied)
}

/// One-time migration for legacy SQLite caches lacking `meta_state['applied_segments']`:
/// idempotently replay all snapshot-uncovered on-disk sealed segments before recording them
/// as applied, so any segment previously stranded on disk is healed instead of blessed.
fn backfill_legacy_applied_segments(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
) -> Result<()> {
    let uncovered = list_unapplied_local_segments_in_conn(conn, store_dir)?;
    let seg_paths: Vec<PathBuf> = uncovered.into_iter().map(|s| s.path).collect();
    let ops = OpLogManager::read_segments(&seg_paths)?;
    for env in &ops {
        clock.observe(&env.hlc);
    }
    let tx = conn.transaction()?;
    let purge_plan = apply_ops_batch_in_tx_with_store(&tx, &ops, Some(data_store_dir))?;
    record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
    tx.commit()?;
    purge_plan.execute();
    Ok(())
}

fn applied_segments_frontier(conn: &Connection) -> Result<BTreeMap<String, u64>> {
    let mut frontier = BTreeMap::new();
    for (rep, seq) in read_applied_segments(conn)?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|key| {
            let (rep, fname) = key.split_once('/')?;
            let seq = crate::oplog::extract_seq_from_seg_name(fname)?;
            Some((rep.to_string(), seq))
        })
    {
        let cur = frontier.entry(rep).or_insert(0);
        *cur = (*cur).max(seq);
    }
    Ok(frontier)
}

fn list_unapplied_local_segments_in_conn(
    conn: &Connection,
    store_dir: &Path,
) -> Result<Vec<LocalSegmentRef>> {
    let mut covered = read_meta_frontier(conn)?;
    if let Some(manifest) = SnapshotManager::load_latest_local_manifest(store_dir)? {
        for (rep, seq) in manifest.covered_frontier {
            let cur = covered.entry(rep).or_insert(0);
            *cur = (*cur).max(seq);
        }
    }
    let applied = read_applied_segments(conn)?.unwrap_or_default();
    let mut out = Vec::new();
    for seg in OpLogManager::list_sealed_segments(store_dir)? {
        let cov = covered.get(&seg.replica_id).copied().unwrap_or(0);
        if crate::oplog::extract_seq_from_seg_name(&seg.filename).is_some_and(|seq| seq <= cov) {
            continue;
        }
        let key = format!("{}/{}", seg.replica_id, seg.filename);
        if !applied.contains(&key) {
            out.push(seg);
        }
    }
    Ok(out)
}

fn compute_compaction_inputs(
    conn: &Connection,
    store_dir: &Path,
) -> Result<(BTreeMap<String, u64>, Option<kernel_core::hlc::Hlc>)> {
    let prev_manifest = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let mut covered_frontier = read_meta_frontier(conn)?;
    if let Some(ref prev) = prev_manifest {
        for (rep, seq) in &prev.covered_frontier {
            let cur = covered_frontier.entry(rep.clone()).or_insert(0);
            *cur = (*cur).max(*seq);
        }
    }
    for (rep, seq) in applied_segments_frontier(conn)? {
        let cur = covered_frontier.entry(rep).or_insert(0);
        *cur = (*cur).max(seq);
    }
    let prev_max_hlc = prev_manifest.and_then(|m| m.max_hlc);
    let db_max_hlc = SnapshotManager::query_max_applied_hlc(conn)?;
    let max_hlc = match (prev_max_hlc, db_max_hlc) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    Ok((covered_frontier, max_hlc))
}

fn persist_snapshot_meta_in_tx(
    tx: &rusqlite::Transaction<'_>,
    manifest: &SnapshotManifest,
) -> Result<()> {
    let frontier_json = serde_json::to_string(&manifest.covered_frontier)?;
    tx.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('covered_frontier', ?1)",
        [&frontier_json],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('latest_snapshot_id', ?1)",
        [&manifest.snapshot_id],
    )?;
    let remaining: BTreeSet<String> = read_applied_segments(tx)?
        .unwrap_or_default()
        .into_iter()
        .filter(|key| {
            key.split_once('/').is_some_and(|(rep, fname)| {
                let cov = manifest.covered_frontier.get(rep).copied().unwrap_or(0);
                !crate::oplog::extract_seq_from_seg_name(fname).is_some_and(|seq| seq <= cov)
            })
        })
        .collect();
    write_applied_segments(tx, &remaining)?;
    Ok(())
}

fn finalize_local_snapshot_commit(
    store_dir: &Path,
    conn: &Connection,
    graph: &ArcSwap<MemoryGraph>,
    manifest: &SnapshotManifest,
    expired_rows_pruned: usize,
    prune_local_segments: bool,
) -> Result<LocalCompactReport> {
    if expired_rows_pruned > 0 {
        let rebuilt = MemoryGraph::build_from_db(conn)?;
        graph.store(Arc::new(rebuilt));
    }

    let mut warnings = Vec::new();
    let (covered_segments_pruned, old_snapshots_pruned) = if prune_local_segments {
        let (segs, seg_warns) =
            OpLogManager::prune_covered_segments_with_warnings(store_dir, &manifest.covered_frontier)?;
        let (snaps, snap_warns) =
            SnapshotManager::gc_old_local_snapshots_with_warnings(store_dir, &manifest.snapshot_id)?;
        warnings.extend(seg_warns);
        warnings.extend(snap_warns);
        (segs, snaps)
    } else {
        (0, 0)
    };

    persist_sealed_fingerprint(store_dir, conn)?;

    let compressed_bytes: u64 = manifest.chunks.iter().map(|c| c.compressed_bytes).sum();
    Ok(LocalCompactReport {
        snapshot_id: manifest.snapshot_id.clone(),
        chunks_total: manifest.chunks.len(),
        compressed_bytes,
        covered_replicas: manifest.covered_frontier.len(),
        covered_segments_pruned,
        old_snapshots_pruned,
        expired_rows_pruned,
        warnings,
    })
}

fn read_meta_frontier(conn: &Connection) -> Result<BTreeMap<String, u64>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta_state WHERE key = 'covered_frontier'",
            [],
            map_string_col0,
        )
        .optional()?;
    match raw {
        Some(s) => serde_json::from_str::<BTreeMap<String, u64>>(&s)
            .context("parse meta_state covered_frontier"),
        None => Ok(BTreeMap::new()),
    }
}

fn rebuild_conn_from_snapshot_or_oplog(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock_opt: Option<&HlcClock>,
) -> Result<(Option<SnapshotManifest>, usize, usize)> {
    if let Some(manifest) = SnapshotManager::load_latest_local_manifest(store_dir)? {
        if let (Some(c), Some(ref h)) = (clock_opt, &manifest.max_hlc) {
            c.observe(h);
        }
        let uncovered =
            OpLogManager::list_uncovered_segments(store_dir, &manifest.covered_frontier)?;
        let seg_paths: Vec<PathBuf> = uncovered.iter().map(|s| s.path.clone()).collect();
        let mut tail_ops = OpLogManager::read_segments(&seg_paths)?;
        tail_ops.extend(OpLogManager::read_wal_only(store_dir)?);
        tail_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
        if let Some(c) = clock_opt {
            for env in &tail_ops {
                c.observe(&env.hlc);
            }
        }
        let tx = conn.transaction()?;
        SnapshotManager::restore_snapshot_in_tx(&tx, store_dir, Some(data_store_dir), &manifest)?;
        let purge_tail = if !tail_ops.is_empty() {
            apply_ops_batch_in_tx_with_store(&tx, &tail_ops, Some(data_store_dir))?
        } else {
            Default::default()
        };
        persist_snapshot_meta_in_tx(&tx, &manifest)?;
        tx.commit()?;
        purge_tail.execute();
        return Ok((Some(manifest), uncovered.len(), tail_ops.len()));
    }

    let (all_ops, seg_count, _corrupt) = OpLogManager::read_all_ops(store_dir)?;
    if !all_ops.is_empty() {
        if let Some(c) = clock_opt {
            for env in &all_ops {
                c.observe(&env.hlc);
            }
        }
        let tx = conn.transaction()?;
        let purge_all = apply_ops_batch_in_tx_with_store(&tx, &all_ops, Some(data_store_dir))?;
        tx.commit()?;
        purge_all.execute();
    }
    Ok((None, seg_count, all_ops.len()))
}

fn persist_sealed_fingerprint(store_dir: &Path, conn: &Connection) -> Result<()> {
    let fp = OpLogManager::sealed_fingerprint(store_dir)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('sealed_fingerprint', ?1)",
        [&fp])?;
    Ok(())
}

pub(crate) fn push_scope_sql(
    sql: &mut String,
    params: &mut Vec<rusqlite::types::Value>,
    col: &str,
    filter: &ScopeFilter,
) {
    if let Some(allowed) = filter.allowed_scopes() {
        let placeholders = vec!["?"; allowed.len()].join(", ");
        sql.push_str(&format!(" AND {} IN ({})", col, placeholders));
        for s in allowed {
            params.push(s.to_string().into());
        }
    }
}

fn map_string_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

fn map_i64_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    r.get(0)
}

fn map_inbox_summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

fn map_string_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_session_corr_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

/// Correlate an MCP-minted session (`ses_*`) with its sibling host-hook session(s)
/// (Antigravity `conversationId`, Claude `session_id`, Codex `thread_id`) for the same host client.
/// Prefers exact workspace/repo/scope matches; falls back to the single most recently active hook
/// session for the same host client when global plugins spawn `chaosfold mcp` from the plugin directory.
fn find_correlated_hook_sessions(
    conn: &Connection,
    session_id: &str,
    only_dirty: bool,
) -> Result<Vec<(String, String)>> {
    if !session_id.starts_with("ses_") {
        return Ok(Vec::new());
    }
    let Some((client_name, cwd, repo_root, scope_id)) = conn
        .query_row(
            "SELECT client_name, cwd, repo_root, scope_id FROM sessions WHERE session_id = ?1",
            [session_id],
            map_session_corr_row,
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
    if client_name.trim().is_empty() || client_name == "unknown" {
        return Ok(Vec::new());
    }
    let dirty_clause = if only_dirty {
        " AND touched_files_json != '[]'"
    } else {
        ""
    };
    let exact_sql = format!(
        "SELECT session_id, cwd FROM sessions
         WHERE session_id != ?1
           AND session_id NOT LIKE 'ses_%'
           AND status = 'active'
           AND client_name = ?2{dirty_clause}
           AND (
               (?3 != '' AND (cwd = ?3 OR repo_root = ?3))
               OR (?4 != '' AND (cwd = ?4 OR repo_root = ?4))
               OR (?5 != '' AND ?5 != 'personal' AND scope_id = ?5)
           )
         ORDER BY last_seen_at DESC"
    );
    let mut stmt = conn.prepare(&exact_sql)?;
    let exact_rows = stmt.query_map(
        params![session_id, client_name, cwd, repo_root, scope_id],
        map_string_pair_row)?;
    let exact: Vec<(String, String)> = exact_rows.collect::<rusqlite::Result<Vec<_>>>()?;
    if !exact.is_empty() {
        return Ok(exact);
    }

    let recent_sql = format!(
        "SELECT session_id, cwd FROM sessions
         WHERE session_id != ?1
           AND session_id NOT LIKE 'ses_%'
           AND status = 'active'
           AND client_name = ?2{dirty_clause}
         ORDER BY last_seen_at DESC
         LIMIT 1"
    );
    let mut recent_stmt = conn.prepare(&recent_sql)?;
    let recent_rows = recent_stmt.query_map(params![session_id, client_name], map_string_pair_row)?;
    let recent: Vec<(String, String)> = recent_rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(recent)
}

fn map_string_i64_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_i64_pair_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64)> {
    Ok((r.get(0)?, r.get(1)?))
}

fn map_asset_candidate_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetCandidateRecord> {
    Ok(AssetCandidateRecord {
        path: r.get(0)?,
        kind_hint: r.get(1)?,
        ext: r.get(2)?,
        byte_size: r.get(3)?,
        first_seen_at: r.get(4)?,
        last_seen_at: r.get(5)?,
        seen_count: r.get(6)?,
        session_id: r.get(7)?,
        cwd: r.get(8)?,
        suggested_virtual_path: r.get(9)?,
        status: r.get(10)?,
    })
}

fn map_eval_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw: String = r.get(5)?;
    let summary: Value = serde_json::from_str(&raw).unwrap_or(Value::Object(Default::default()));
    Ok(serde_json::json!({
        "run_id": r.get::<_, String>(0)?,
        "case_id": r.get::<_, String>(1)?,
        "scope_id": r.get::<_, String>(2)?,
        "verdict": r.get::<_, String>(3)?,
        "trace_id": r.get::<_, String>(4)?,
        "summary": summary,
        "ran_at": r.get::<_, String>(6)?,
    }))
}

fn map_string_triple_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

fn map_memory_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let prov_raw: String = r.get(20)?;
    let conflicts_raw: String = r.get(22)?;
    let conflict_branches: Vec<MemoryConflictBranch> =
        serde_json::from_str(&conflicts_raw).unwrap_or_default();
    Ok(MemoryRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        key: r.get(2)?,
        name: r.get(3)?,
        title: r.get(4)?,
        layer: r.get(5)?,
        status: r.get(6)?,
        is_init: r.get::<_, i64>(7)? != 0,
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
        provenance: serde_json::from_str(&prov_raw).unwrap_or(Value::Object(Default::default())),
        tags: Vec::new(),
        aliases: Vec::new(),
        related_files: Vec::new(),
        related_symbols: Vec::new(),
        source_learning_ids: Vec::new(),
        recent_confirmation_ids: Vec::new(),
        edges: Vec::new(),
        conflict_branches,
        revision: r.get(21)?,
    })
}

fn clean_preview_line(raw: &str, max_chars: usize) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>' | ' '))
        .replace("**", "")
        .replace('`', "");
    let compact = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn first_preview_item(items: &[String]) -> String {
    items
        .iter()
        .map(|s| clean_preview_line(s, 140))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

fn extract_stage_preview(current_state: &str) -> String {
    let mut in_status = false;
    let mut fallback = String::new();
    for raw_line in current_state.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        if trimmed.starts_with('#') {
            let lower = trimmed.to_lowercase();
            in_status = lower.contains("status") || lower.contains("current");
            continue;
        }
        let cleaned = clean_preview_line(trimmed, 140);
        if cleaned.is_empty() {
            continue;
        }
        if in_status {
            return cleaned;
        }
        if fallback.is_empty() {
            fallback = cleaned;
        }
    }
    fallback
}

fn map_workstream_summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamSummary> {
    let repos: String = r.get(6)?;
    let blockers_raw: String = r.get(14)?;
    let next_steps_raw: String = r.get(15)?;
    let current_state: String = r.get(16)?;
    let latest_ms: Option<String> = r.get(17)?;
    let latest_ms_at: Option<String> = r.get(18)?;
    let cautions_raw: String = r.get(21)?;
    let provenance_raw: String = r.get(22)?;
    let cautions: Vec<String> = serde_json::from_str(&cautions_raw).unwrap_or_default();
    let blockers: Vec<String> = serde_json::from_str(&blockers_raw).unwrap_or_default();
    let next_steps: Vec<String> = serde_json::from_str(&next_steps_raw).unwrap_or_default();
    let provenance: Value =
        serde_json::from_str(&provenance_raw).unwrap_or(Value::Object(Default::default()));
    Ok(WorkstreamSummary {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        goal: r.get(5)?,
        repo_refs: serde_json::from_str(&repos).unwrap_or_default(),
        revision: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        refs_count: r.get(10)?,
        open_todos_count: r.get(11)?,
        done_todos_count: r.get(12)?,
        blocked_todos_count: r.get(13)?,
        cautions_count: cautions.len() as i64,
        caution_preview: first_preview_item(&cautions),
        blockers_count: blockers.len() as i64,
        blocker_preview: first_preview_item(&blockers),
        next_step_preview: first_preview_item(&next_steps),
        stage_preview: extract_stage_preview(&current_state),
        latest_milestone: latest_ms.map(|s| clean_preview_line(&s, 140)).unwrap_or_default(),
        latest_milestone_at: latest_ms_at,
        state_bytes: r.get(19)?,
        has_canvas: r.get::<_, i64>(20)? != 0,
        pinned: kernel_core::models::extract_ws_pinned(&provenance),
        parent_workstream_id: kernel_core::models::extract_ws_parent_id(&provenance),
        parent_todo_id: kernel_core::models::extract_ws_parent_todo_id(&provenance),
        depends_on: kernel_core::models::extract_ws_depends_on(&provenance),
        child_workstreams_count: 0,
        active_children_count: 0,
        ready_children_count: 0,
        waiting_children_count: 0,
        done_children_count: 0,
    })
}

fn enrich_workstream_summary_dag_stats(
    conn: &Connection,
    rows: &mut [WorkstreamSummary],
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT w.id, w.status, w.blockers_json, w.provenance_json,
                MAX(
                    w.updated_at,
                    COALESCE((SELECT MAX(t.updated_at) FROM todos t WHERE t.deleted = 0 AND t.workstream_id = w.id), ''),
                    COALESCE((SELECT MAX(te.timestamp) FROM timeline_events te WHERE te.workstream_id = w.id), ''),
                    COALESCE((SELECT MAX(r.updated_at) FROM workstream_refs r WHERE r.workstream_id = w.id), '')
                )
         FROM workstreams w WHERE w.deleted = 0",)?;
    struct ChildMeta {
        status: String,
        parent_id: Option<String>,
        depends_on: Vec<String>,
        has_blockers: bool,
        updated_at: String,
    }
    let mut status_by_id: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut metas: Vec<ChildMeta> = Vec::new();
    let map_row = |r: &rusqlite::Row<'_>| {
        let id: String = r.get(0)?;
        let status: String = r.get(1)?;
        let blockers_raw: String = r.get(2)?;
        let prov_raw: String = r.get(3)?;
        let updated_at: String = r.get(4)?;
        Ok((id, status, blockers_raw, prov_raw, updated_at))
    };
    let iter = stmt.query_map([], map_row)?;
    for item in iter {
        let (id, status, blockers_raw, prov_raw, updated_at) = item?;
        let blockers: Vec<String> = serde_json::from_str(&blockers_raw).unwrap_or_default();
        let prov: Value =
            serde_json::from_str(&prov_raw).unwrap_or(Value::Object(Default::default()));
        status_by_id.insert(id, status.clone());
        metas.push(ChildMeta {
            status,
            parent_id: kernel_core::models::extract_ws_parent_id(&prov),
            depends_on: kernel_core::models::extract_ws_depends_on(&prov),
            has_blockers: !blockers.is_empty(),
            updated_at,
        });
    }
    #[derive(Default)]
    struct ParentAgg {
        total: i64,
        active: i64,
        ready: i64,
        waiting: i64,
        done: i64,
        max_updated: String,
    }
    let mut by_parent: std::collections::HashMap<String, ParentAgg> =
        std::collections::HashMap::new();
    for m in metas {
        let Some(pid) = m.parent_id else {
            continue;
        };
        let agg = by_parent.entry(pid).or_default();
        agg.total += 1;
        if m.updated_at > agg.max_updated {
            agg.max_updated = m.updated_at;
        }
        if kernel_core::models::is_closed_workstream_status(&m.status) {
            agg.done += 1;
        } else if m.status == "planned" {
            let deps_done = m.depends_on.iter().all(|dep| {
                status_by_id
                    .get(dep)
                    .is_some_and(|st| kernel_core::models::is_closed_workstream_status(st))
            });
            if deps_done && !m.has_blockers {
                agg.ready += 1;
            } else {
                agg.waiting += 1;
            }
        } else {
            agg.active += 1;
        }
    }
    if by_parent.is_empty() {
        return Ok(());
    }
    for row in rows.iter_mut() {
        if let Some(agg) = by_parent.get(&row.id) {
            row.child_workstreams_count = agg.total;
            row.active_children_count = agg.active;
            row.ready_children_count = agg.ready;
            row.waiting_children_count = agg.waiting;
            row.done_children_count = agg.done;
            if agg.max_updated > row.updated_at {
                row.updated_at = agg.max_updated.clone();
            }
        }
    }
    rows.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.slug.cmp(&b.slug))
    });
    Ok(())
}

fn map_workstream_ref_meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRefMeta> {
    Ok(WorkstreamRefMeta {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_bytes: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn map_timeline_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineEvent> {
    let files_raw: String = r.get(8)?;
    let meta_raw: String = r.get(10)?;
    Ok(TimelineEvent {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        timestamp: r.get(2)?,
        workstream_id: r.get(3)?,
        todo_id: r.get(4)?,
        kind: r.get(5)?,
        summary: r.get(6)?,
        details: r.get(7)?,
        files: serde_json::from_str(&files_raw).unwrap_or_default(),
        commit_sha: r.get(9)?,
        metadata: serde_json::from_str(&meta_raw).unwrap_or(Value::Object(Default::default())),
    })
}

fn map_recipe_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecipeRecord> {
    Ok(RecipeRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        tier: r.get(5)?,
        version: r.get(6)?,
        body: r.get(7)?,
        input_assets: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        output_asset: r.get(9)?,
        assertions: serde_json::from_str(&r.get::<_, String>(10)?)
            .unwrap_or(Value::Array(vec![])),
        last_run_at: r.get(11)?,
        last_run_status: r.get(12)?,
        provenance: serde_json::from_str(&r.get::<_, String>(13)?)
            .unwrap_or(Value::Object(Default::default())),
        verification_status: r.get(14)?,
        revision: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

fn map_timeline_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    Ok(ActivityItem {
        id: r.get(0)?,
        source_type: "timeline".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        entity_ref: r.get(0)?,
        workstream_slug: r.get(5)?,
        status: "logged".into(),
    })
}

fn map_learning_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    let dl: String = r.get(3)?;
    let sum: String = r.get(4)?;
    Ok(ActivityItem {
        id: r.get(0)?,
        source_type: "learning".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: if sum.is_empty() {
            dl.clone()
        } else {
            sum.chars().take(140).collect()
        },
        summary: dl,
        entity_ref: r.get(0)?,
        workstream_slug: r.get(5)?,
        status: r.get(6)?,
    })
}

fn map_memory_activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityItem> {
    let key: String = r.get(0)?;
    Ok(ActivityItem {
        id: format!("mem:{}", key),
        source_type: "memory".into(),
        kind: r.get(1)?,
        timestamp: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        entity_ref: key,
        workstream_slug: String::new(),
        status: r.get(5)?,
    })
}

fn map_chat_density_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

pub fn is_repo_file_touch(item: &str) -> bool {
    let t = item.trim();
    !t.is_empty() && !t.starts_with("cmd:") && !t.starts_with("tool:")
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn map_turn_stats_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64, String)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

pub const LONG_GAP_RESUME_SECS: i64 = 3600;
const MAX_DELTA_ITEMS_PER_SECTION: usize = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionGraphState {
    read_revisions: BTreeMap<String, String>,
    visited_routers: BTreeMap<String, Vec<String>>,
    self_revisions: BTreeMap<String, String>,
    last_watermark_at: String,
    last_prompt_at: String,
}

fn map_session_graph_state_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGraphState> {
    let read_raw: String = r.get(0)?;
    let routers_raw: String = r.get(1)?;
    let self_raw: String = r.get(2)?;
    Ok(SessionGraphState {
        read_revisions: serde_json::from_str(&read_raw).unwrap_or_default(),
        visited_routers: serde_json::from_str(&routers_raw).unwrap_or_default(),
        self_revisions: serde_json::from_str(&self_raw).unwrap_or_default(),
        last_watermark_at: r.get(3)?,
        last_prompt_at: r.get(4)?,
    })
}

fn load_session_graph_state(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionGraphState>> {
    conn.query_row(
        "SELECT read_revisions_json, visited_routers_json, self_revisions_json,
                last_watermark_at, last_prompt_at
         FROM session_graph_state WHERE session_id = ?1",
        [session_id],
        map_session_graph_state_row,
    )
    .optional()
    .map_err(Into::into)
}

fn save_session_graph_state(
    conn: &Connection,
    session_id: &str,
    st: &SessionGraphState,
) -> Result<()> {
    let read_json = serde_json::to_string(&st.read_revisions)?;
    let routers_json = serde_json::to_string(&st.visited_routers)?;
    let self_json = serde_json::to_string(&st.self_revisions)?;
    conn.execute(
        "INSERT OR REPLACE INTO session_graph_state(
            session_id, read_revisions_json, visited_routers_json,
            self_revisions_json, last_watermark_at, last_prompt_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session_id,
            read_json,
            routers_json,
            self_json,
            st.last_watermark_at,
            st.last_prompt_at
        ],
    )?;
    Ok(())
}

fn active_router_children(g: &MemoryGraph, rnode: &GraphNodeSummary) -> Vec<String> {
    rnode
        .load_next
        .iter()
        .filter(|ck| g.nodes_by_key.get(*ck).is_some_and(|cn| cn.status == "active"))
        .cloned()
        .collect()
}

fn format_delta_node_brief(node: &GraphNodeSummary) -> String {
    if !node.superseded_by.is_empty() {
        format!("`{}` (superseded -> `{}`)", node.key, node.superseded_by[0])
    } else if node.status != "active" {
        format!("`{}` ({})", node.key, node.status)
    } else {
        format!("`{}` ({})", node.key, truncate_preview(&node.title, 48))
    }
}

fn format_capped_delta_list(items: &[String], max_items: usize) -> String {
    let shown: Vec<&str> = items.iter().take(max_items).map(String::as_str).collect();
    if items.len() > max_items {
        format!("{} (+{} more)", shown.join(", "), items.len() - max_items)
    } else {
        shown.join(", ")
    }
}

fn collect_target_session_ids(
    conn: &Connection,
    session_id: Option<&str>,
    cwd: Option<&str>,
) -> Result<Vec<String>> {
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(vec![sid.to_string()]);
    }
    if let Some(dir) = cwd.map(str::trim) {
        return find_active_session_ids_for_cwd(conn, dir);
    }
    Ok(Vec::new())
}

fn collect_target_session_ids_with_correlated(
    conn: &Connection,
    session_id: Option<&str>,
    cwd: Option<&str>,
) -> Result<Vec<String>> {
    let mut sids = collect_target_session_ids(conn, session_id, cwd)?;
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        for (hook_sid, _) in find_correlated_hook_sessions(conn, sid, false)? {
            sids.push(hook_sid);
        }
    }
    Ok(sids)
}

fn find_active_session_ids_for_cwd(conn: &Connection, dir: &str) -> Result<Vec<String>> {
    if dir.is_empty() || is_non_project_path(Path::new(dir)) {
        let cutoff = (chrono::Utc::now() - chrono::Duration::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stmt = conn.prepare(
            "SELECT session_id FROM sessions
             WHERE status = 'active'
               AND cwd = ''
               AND scope_id = 'personal'
               AND last_seen_at >= ?1
             ORDER BY last_seen_at DESC")?;
        let rows = stmt.query_map([cutoff], map_string_col0)?;
        return rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into);
    }
    let mut stmt = conn.prepare(
        "SELECT session_id FROM sessions
         WHERE status = 'active'
           AND (cwd = ?1 OR repo_root = ?1 OR (repo_root != '' AND ?1 LIKE repo_root || '/%'))")?;
    let rows = stmt.query_map([dir], map_string_col0)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn current_session_transcript_len(conn: &Connection, session_id: &str) -> i64 {
    let tp: Option<String> = conn
        .query_row(
            "SELECT transcript_path FROM sessions WHERE session_id = ?1",
            [session_id],
            map_string_col0,
        )
        .optional()
        .ok()
        .flatten();
    tp.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len() as i64)
        .unwrap_or(0)
}

fn map_session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let touched_raw: String = r.get(7)?;
    let recalled_raw: String = r.get(16)?;
    Ok(SessionRecord {
        session_id: r.get(0)?,
        client_name: r.get(1)?,
        scope_id: r.get(2)?,
        cwd: r.get(3)?,
        repo_root: r.get(4)?,
        bound_workstream_id: r.get(5)?,
        transcript_path: r.get(6)?,
        touched_files: serde_json::from_str(&touched_raw).unwrap_or_default(),
        exploration_count: r.get(8)?,
        chat_turns_since_persist: r.get(9)?,
        chat_chars_since_persist: r.get(10)?,
        chat_total_turns: r.get(11)?,
        chat_nudge_cooldown_until: r.get(12)?,
        chat_transcript_byte_off: r.get(13)?,
        unbound_nudge_sent: r.get::<_, i64>(14)? != 0,
        last_reminded_touch_count: r.get(15)?,
        recalled_conceptual_keys: serde_json::from_str(&recalled_raw).unwrap_or_default(),
        last_persisted_at: r.get(17)?,
        started_at: r.get(18)?,
        last_seen_at: r.get(19)?,
        status: r.get(20)?,
    })
}

fn map_workstream_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Workstream> {
    let provenance: Value = serde_json::from_str(&r.get::<_, String>(12)?)
        .unwrap_or(Value::Object(Default::default()));
    let parent_workstream_id = kernel_core::models::extract_ws_parent_id(&provenance);
    let parent_todo_id = kernel_core::models::extract_ws_parent_todo_id(&provenance);
    let depends_on = kernel_core::models::extract_ws_depends_on(&provenance);
    let linked_asset_uris = kernel_core::models::extract_ws_linked_asset_uris(&provenance);
    let pinned = kernel_core::models::extract_ws_pinned(&provenance);
    Ok(Workstream {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        status: r.get(4)?,
        goal: r.get(5)?,
        current_state: r.get(6)?,
        cautions: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
        decisions: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        blockers: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        open_questions: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        next_steps: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        touched_files: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        provenance,
        parent_workstream_id,
        parent_todo_id,
        depends_on,
        linked_asset_uris,
        pinned,
        repo_refs: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        canvas_layout: serde_json::from_str(&r.get::<_, String>(14)?)
            .unwrap_or(Value::Object(Default::default())),
        revision: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

fn map_workstream_ref_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkstreamRef> {
    Ok(WorkstreamRef {
        id: r.get(0)?,
        workstream_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        kind: r.get(4)?,
        content_md: r.get(5)?,
        metadata: serde_json::from_str(&r.get::<_, String>(6)?)
            .unwrap_or(Value::Object(Default::default())),
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn map_todo_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Todo> {
    let tags_raw: String = r.get(10)?;
    let attachments_raw: String = r.get(11)?;
    Ok(Todo {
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
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        attachments: serde_json::from_str(&attachments_raw).unwrap_or_default(),
        revision: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

fn map_learning_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LearningRecord> {
    let sug: String = r.get(12)?;
    let rel: String = r.get(13)?;
    let prom: String = r.get(16)?;
    Ok(LearningRecord {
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
        suggested_targets: serde_json::from_str(&sug).unwrap_or_default(),
        related_files: serde_json::from_str(&rel).unwrap_or_default(),
        see_also: r.get(14)?,
        status: r.get(15)?,
        promoted_memory_ids: serde_json::from_str(&prom).unwrap_or_default(),
    })
}

fn map_asset_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetRecord> {
    let kind: String = r.get(5)?;
    let description: String = r.get(4)?;
    let object_count: i64 = r.get(13)?;
    let descriptor: kernel_core::models::AssetDescriptor =
        serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default();
    Ok(AssetRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        uri: r.get(2)?,
        title: r.get(3)?,
        description: description.clone(),
        kind: kind.clone(),
        storage_mode: r.get(6)?,
        source_url: r.get(7)?,
        mount_name: r.get(8)?,
        remote_prefix: r.get(9)?,
        local_blob_sha256: r.get(10)?,
        mime_type: r.get(11)?,
        byte_size: r.get(12)?,
        object_count,
        etag: r.get(14)?,
        schema: serde_json::from_str(&r.get::<_, String>(15)?)
            .unwrap_or(Value::Object(Default::default())),
        descriptor: descriptor.normalized(&kind, object_count, &description),
        current_version: r.get(17)?,
        tags: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
        derived_from: serde_json::from_str(&r.get::<_, String>(19)?).unwrap_or_default(),
        provenance: serde_json::from_str(&r.get::<_, String>(20)?)
            .unwrap_or(Value::Object(Default::default())),
        verification_status: r.get(21)?,
        revision: r.get(22)?,
        created_at: r.get(23)?,
        updated_at: r.get(24)?,
    })
}

fn map_eval_case_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EvalCaseRecord> {
    Ok(EvalCaseRecord {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        case_id: r.get(2)?,
        suite: r.get(3)?,
        case_type: r.get(4)?,
        status: r.get(5)?,
        description: r.get(6)?,
        question: r.get(7)?,
        active_answer_id: r.get(8)?,
        current_answer: serde_json::from_str(&r.get::<_, String>(9)?)
            .unwrap_or(Value::Object(Default::default())),
        answer_history: serde_json::from_str(&r.get::<_, String>(10)?)
            .unwrap_or(Value::Array(vec![])),
        evidence: serde_json::from_str(&r.get::<_, String>(11)?)
            .unwrap_or(Value::Object(Default::default())),
        diagnostics: serde_json::from_str(&r.get::<_, String>(12)?)
            .unwrap_or(Value::Object(Default::default())),
        tags: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        updated_at: r.get(14)?,
    })
}

/// Check whether an eval case references any memory identifier in `targets` via either
/// `evidence` (`source_memory_ids` / `memory_ids` / `memories`) or `diagnostics.recall_surface`
/// (`expected_memory_ids` / `start_memory_ids`).
pub fn eval_case_matches_memory_refs(c: &EvalCaseRecord, targets: &[String]) -> bool {
    let mut refs: Vec<&str> = Vec::new();
    for key in ["source_memory_ids", "memory_ids", "memories"] {
        if let Some(arr) = c.evidence.get(key).and_then(|v| v.as_array()) {
            refs.extend(arr.iter().filter_map(serde_json::Value::as_str));
        }
    }
    for key in ["expected_memory_ids", "start_memory_ids"] {
        if let Some(arr) = c
            .diagnostics
            .get("recall_surface")
            .and_then(|rs| rs.get(key))
            .and_then(|v| v.as_array())
        {
            refs.extend(arr.iter().filter_map(serde_json::Value::as_str));
        }
    }
    refs.iter()
        .any(|r| targets.iter().any(|t| !t.is_empty() && t == r))
}

fn map_recall_trace_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecallTraceRecord> {
    Ok(RecallTraceRecord {
        trace_id: r.get(0)?,
        session_id: r.get(1)?,
        question: r.get(2)?,
        steps: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        outcome: r.get(4)?,
        notes: r.get(5)?,
        missing_target: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn map_reflection_proposal_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ReflectionProposal> {
    Ok(ReflectionProposal {
        id: r.get(0)?,
        scope_id: r.get(1)?,
        kind: r.get(2)?,
        status: r.get(3)?,
        title: r.get(4)?,
        rationale: r.get(5)?,
        target_memory_key: r.get(6)?,
        payload: serde_json::from_str(&r.get::<_, String>(7)?)
            .unwrap_or(Value::Object(Default::default())),
        source_trace_ids: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        source_learning_ids: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        source_turn_refs: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        dream_run_id: r.get(11)?,
        created_at: r.get(12)?,
        resolved_at: r.get(13)?,
    })
}

fn map_cursor_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, i64, i64, i64, i64)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
    ))
}

fn map_transcript_session_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptSessionSummary> {
    Ok(TranscriptSessionSummary {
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
        purged: r.get::<_, i64>(12)? != 0,
    })
}

fn map_transcript_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptTurn> {
    Ok(TranscriptTurn {
        turn_id: r.get(0)?,
        session_id: r.get(1)?,
        workstream_id: r.get(2)?,
        host: r.get(3)?,
        turn_index: r.get(4)?,
        source_seq: r.get(5)?,
        role: r.get(6)?,
        phase: r.get(7)?,
        timestamp: r.get(8)?,
        content: r.get(9)?,
        tool_calls: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        signal_tags: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        redacted: r.get::<_, i64>(12)? != 0,
        char_len: r.get(13)?,
    })
}

fn map_dream_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DreamRun> {
    Ok(DreamRun {
        run_id: r.get(0)?,
        scope_id: r.get(1)?,
        mode: r.get(2)?,
        status: r.get(3)?,
        executor: r.get(4)?,
        lease_expires_at: r.get(5)?,
        sessions_covered: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
        session_watermarks: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        turns_scanned: r.get(8)?,
        proposals_created: r.get(9)?,
        notes: r.get(10)?,
        started_at: r.get(11)?,
        completed_at: r.get(12)?,
    })
}

fn map_hydrated_cache_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HydratedCacheEntry> {
    Ok(HydratedCacheEntry {
        cache_key: r.get(0)?,
        asset_id: r.get(1)?,
        source_url: r.get(2)?,
        bucket: r.get(3)?,
        object_key: r.get(4)?,
        etag: r.get(5)?,
        rel_path: r.get(6)?,
        byte_size: r.get(7)?,
        pinned: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        last_accessed_at: r.get(10)?,
    })
}

fn map_cache_evict_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptRemoteObjectRecord {
    pub destination_id: String,
    pub remote_key: String,
    pub session_id: String,
    pub chunk_id: String,
    pub blake3_hash: String,
    pub encrypted: bool,
}

fn map_transcript_remote_object_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptRemoteObjectRecord> {
    Ok(TranscriptRemoteObjectRecord {
        destination_id: r.get(0)?,
        remote_key: r.get(1)?,
        session_id: r.get(2)?,
        chunk_id: r.get(3)?,
        blake3_hash: r.get(4)?,
        encrypted: r.get::<_, i64>(5)? != 0,
    })
}

fn map_upload_ledger_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

fn map_transcript_chunk_sync_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TranscriptChunkSyncRecord> {
    Ok(TranscriptChunkSyncRecord {
        chunk_id: r.get(0)?,
        session_id: r.get(1)?,
        blob_rel_path: r.get(2)?,
        blake3_hash: r.get(3)?,
        indexed_local: r.get::<_, i64>(4)? != 0,
    })
}

pub fn sanitize_session_dir_name(session_id: &str) -> String {
    let cleaned: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn derive_session_id_from_path(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("session");
    let hash = blake3::hash(path.to_string_lossy().as_bytes()).to_hex()[..10].to_string();
    format!("ses_{}_{}", sanitize_session_dir_name(stem), hash)
}

const INDEX_INSPECT_BUSY_TIMEOUT_MS: u64 = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistingIndexState {
    Missing,
    RebuildNeeded,
    Valid { sealed_fingerprint: Option<String> },
}

/// Inspect `cache/index.db` with a SQLite `busy_timeout` so transient `SQLITE_BUSY` /
/// `SQLITE_LOCKED` contention returns `Err` instead of ever misclassifying a live database
/// as corrupt/mismatched and unlinking it.
pub fn inspect_existing_index_db(db_path: &Path, busy_timeout_ms: u64) -> Result<ExistingIndexState> {
    if !db_path.exists() {
        return Ok(ExistingIndexState::Missing);
    }
    let Ok(conn) = Connection::open(db_path) else {
        return Ok(ExistingIndexState::RebuildNeeded);
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(busy_timeout_ms));
    let ver_res: rusqlite::Result<Option<String>> = conn
        .query_row(
            "SELECT value FROM meta_state WHERE key = 'schema_version'",
            [],
            map_string_col0,
        )
        .optional();
    let ver = match ver_res {
        Ok(v) => v,
        Err(rusqlite::Error::SqliteFailure(err, _))
            if matches!(
                err.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            return Err(anyhow!(
                "cache/index.db is locked by another process ({:?}); refusing to unlink live database",
                err.code
            ));
        }
        Err(_) => return Ok(ExistingIndexState::RebuildNeeded),
    };
    if ver.as_deref() != Some(&SQLITE_SCHEMA_VERSION.to_string()) {
        return Ok(ExistingIndexState::RebuildNeeded);
    }
    let sealed_fingerprint = conn
        .query_row(
            "SELECT value FROM meta_state WHERE key = 'sealed_fingerprint'",
            [],
            map_string_col0,
        )
        .optional()
        .ok()
        .flatten();
    Ok(ExistingIndexState::Valid { sealed_fingerprint })
}

fn collect_table_counts(conn: &Connection) -> Result<BTreeMap<String, i64>> {
    let tables = [
        "workstreams",
        "workstream_refs",
        "todos",
        "memories",
        "memory_edges",
        "memory_set_items",
        "learnings",
        "timeline_events",
        "assets",
        "recipes",
        "eval_cases",
        "eval_runs",
        "recall_traces",
        "memory_activation_stats",
        "reflection_proposals",
        "transcript_sessions",
        "transcript_chunks",
        "transcript_remote_objects",
        "transcript_turns",
        "dream_runs",
        "daily_notes",
    ];
    let mut map = BTreeMap::new();
    for t in tables {
        let sql = format!("SELECT COUNT(*) FROM {}", t);
        let cnt: i64 = conn.query_row(&sql, [], map_i64_col0)?;
        map.insert(t.to_string(), cnt);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::models::{new_ulid, MemorySetField};
    use tempfile::tempdir;

    #[test]
    fn golden_invariant_cache_wipe_and_rebuild() {
        let dir = tempdir().unwrap();
        {
            let store = Store::open(dir.path()).unwrap();
            let mem_id = new_ulid();
            store
                .commit_ops(
                    ActorRef::default(),
                    None,
                    vec![
                        OpPayload::MemoryUpsert {
                            id: mem_id.clone(),
                            key: "test.golden".into(),
                            name: "test-golden".into(),
                            title: "Golden Invariant".into(),
                            layer: "abstract".into(),
                            status: "active".into(),
                            is_init: true,
                            freshness_profile: "conceptual".into(),
                            description: "Verifies lossless rebuild after cache wipe".into(),
                            body: "Full details about concurrent execution and locking.".into(),
                            base_op_id: String::new(),
                            pattern_key: "test.golden.key".into(),
                            component: "store".into(),
                            kind: "workflow".into(),
                            stage: "design".into(),
                            actionability: "required".into(),
                            recurrence_count: 1,
                            last_updated_at: now_utc_rfc3339(),
                            last_confirmed_at: None,
                            verification_status: "verified".into(),
                            provenance: Value::Object(Default::default()),
                        },
                        OpPayload::MemorySetAdd {
                            memory_id: mem_id.clone(),
                            field: MemorySetField::Aliases,
                            value: "golden-invariant".into(),
                        },
                        OpPayload::EdgeAdd {
                            src_id: "test.golden".into(),
                            kind: EdgeKind::LoadNext,
                            dst_id: "test.child".into(),
                        },
                    ],
                )
                .unwrap();
            let seg = store.seal_wal().unwrap();
            assert!(seg.is_some());
            let doc = store.doctor_verify().unwrap();
            assert!(doc.ok);
            assert_eq!(doc.sealed_segments, 1);
        }

        // Wipe the entire cache directory and reopen!
        fs::remove_dir_all(dir.path().join("cache")).unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        let mem = reopened.get_memory("test.golden").unwrap().unwrap();
        assert_eq!(mem.title, "Golden Invariant");
        assert!(mem.is_init);
        assert_eq!(mem.aliases, vec!["golden-invariant".to_string()]);
        assert_eq!(reopened.graph().init_keys, vec!["test.golden".to_string()]);
    }

    #[test]
    fn extract_workstream_stage_and_preview_lines() {
        assert_eq!(clean_preview_line("- **Status**: `active`  now", 140), "Status: active now");
        assert!(clean_preview_line(&"a".repeat(200), 10).ends_with('…'));
        assert_eq!(first_preview_item(&["---".into(), "  ".into(), "- Ship v2".into()]), "Ship v2");
        assert_eq!(
            extract_stage_preview("\n---\n# Goal\n-\nFirst fallback line\n## Status\n- **Phase 2** live\n"),
            "Phase 2 live"
        );
        assert_eq!(extract_stage_preview("# Goal\nFallback only\nSecond line\n"), "Fallback only");
    }

    #[test]
    fn snapshot_swap_leaves_latest_pointer_untouched_when_local_table_copy_fails() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_swap_guard".into(),
                    slug: "swap-guard-ws".into(),
                    title: "Snapshot Swap Base".into(),
                    status: "active".into(),
                    goal: "verify atomic pointer order".into(),
                    current_state: "base".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Prepare a new manifest whose staged file exists, plus a directory at shadow_path so copy_machine_local_tables fails
        let mut next_manifest = prev.clone();
        next_manifest.snapshot_id = "snap-20260115000000-failed".into();
        let staged_manifest_path =
            SnapshotManager::manifest_path(&store.store_dir(), &next_manifest.snapshot_id);
        crate::replica::atomic_write_json(&staged_manifest_path, &next_manifest).unwrap();
        let bad_shadow = store.cache_dir.join("shadow-is-a-dir");
        fs::create_dir_all(&bad_shadow).unwrap();

        let mut ws = store.writer.lock().unwrap();
        let err = activate_and_swap_shadow_db(
            &mut ws,
            &store.store_dir,
            &store.cache_dir,
            &store.index_db_path,
            &bad_shadow,
            Some(&prev_id),
            &next_manifest,
            MemoryGraph::default(),
            &store.graph,
            false,
        );
        drop(ws);
        assert!(err.is_err());

        // `latest.json` MUST still point to `prev_id` and the failed staged manifest must be cleaned up!
        assert_eq!(
            store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            prev_id
        );
        assert!(!staged_manifest_path.exists());
    }
}
