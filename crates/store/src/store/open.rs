use super::row_mappers::*;
use super::*;
use std::collections::HashSet;
use super::commit::{list_unapplied_local_segments_in_conn, record_applied_segment_paths};
use super::shadow_db::{copy_machine_local_tables_between_conns, persist_snapshot_meta_in_tx};

fn open_readable_previous_index(index_db_path: &Path) -> Option<Connection> {
    if !index_db_path.is_file() {
        return None;
    }
    let conn = Connection::open(index_db_path).ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(INDEX_INSPECT_BUSY_TIMEOUT_MS));
    conn.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(()))
        .ok()?;
    Some(conn)
}

fn cleanup_temp_db_files(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(format!("{}-wal", path.display()));
    let _ = fs::remove_file(format!("{}-shm", path.display()));
}

fn build_preserved_shadow_index(
    old_conn: &Connection,
    rebuild_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
) -> Result<()> {
    let mut rebuild_conn = Connection::open(rebuild_path).context("open shadow rebuild db")?;
    configure_and_init(&rebuild_conn)?;
    rebuild_conn_from_snapshot_or_oplog(
        &mut rebuild_conn,
        store_dir,
        data_store_dir,
        Some(clock),
        ReplaySideEffects::ExecutePurges,
    )?;
    if let Err(err) = copy_machine_local_tables_between_conns(old_conn, &mut rebuild_conn)
        .and_then(|()| crate::apply::normalize_machine_local_tables_in_conn(&mut rebuild_conn))
    {
        tracing::warn!("failed to preserve machine-local tables during rebuild: {err}");
    }
    persist_sealed_fingerprint(store_dir, &rebuild_conn)?;
    let _ = rebuild_conn
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;");
    Ok(())
}

pub(super) fn rebuild_preserving_machine_local_state(
    cache_dir: &Path,
    index_db_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
) -> Result<Connection> {
    if let Some(old_conn) = open_readable_previous_index(index_db_path) {
        let rebuild_path = cache_dir.join(format!("index.db.rebuild-{}", ulid::Ulid::new()));
        let build_res = build_preserved_shadow_index(
            &old_conn,
            &rebuild_path,
            store_dir,
            data_store_dir,
            clock,
        );
        drop(old_conn);
        if let Err(err) = build_res {
            cleanup_temp_db_files(&rebuild_path);
            return Err(err);
        }
        let _ = fs::remove_file(cache_dir.join("index.db-wal"));
        let _ = fs::remove_file(cache_dir.join("index.db-shm"));
        if let Err(err) = fs::rename(&rebuild_path, index_db_path) {
            cleanup_temp_db_files(&rebuild_path);
            return Err(err).context("rename rebuilt index.db into place");
        }
        let _ = kernel_core::atomic_fs::sync_parent_dir(index_db_path);
        let conn = Connection::open(index_db_path).context("reopen rebuilt index.db")?;
        configure_and_init(&conn)?;
        return Ok(conn);
    }

    if index_db_path.exists() {
        cleanup_temp_db_files(index_db_path);
    }
    let mut conn = Connection::open(index_db_path).context("open cache/index.db")?;
    configure_and_init(&conn)?;
    rebuild_conn_from_snapshot_or_oplog(
        &mut conn,
        store_dir,
        data_store_dir,
        Some(clock),
        ReplaySideEffects::ExecutePurges,
    )?;
    persist_sealed_fingerprint(store_dir, &conn)?;
    Ok(conn)
}

fn apply_fast_start_tail_in_conn(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    local_snap: Option<&SnapshotManifest>,
) -> Result<()> {
    if let Some(h) = local_snap.and_then(|s| s.max_hlc.as_ref()) {
        clock.observe(h);
    }
    if let Some(ref h) = SnapshotManager::query_max_applied_hlc(conn)? {
        clock.observe(h);
    }
    // Never trust `sealed_fingerprint` alone as proof that every uncovered on-disk segment has
    // been applied (a local WAL auto-seal can update the fingerprint while a downloaded remote
    // segment sits unapplied on disk). Apply any missing ones.
    let unapplied = list_unapplied_local_segments_in_conn(conn, store_dir)?;
    if !unapplied.is_empty() {
        let seg_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
        let mut ops = OpLogManager::read_segments(&seg_paths)?;
        ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
        for env in &ops {
            clock.observe(&env.hlc);
        }
        let tx = conn.transaction()?;
        let purge_plan = apply_ops_batch_in_tx_with_store(&tx, &ops, Some(data_store_dir))?;
        record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        tx.commit()?;
        purge_plan.execute();
    }
    let wal_ops = OpLogManager::read_wal_only(store_dir)?;
    if !wal_ops.is_empty() {
        for env in &wal_ops {
            clock.observe(&env.hlc);
        }
        let tx = conn.transaction()?;
        let purge_plan = apply_ops_batch_in_tx_with_store(&tx, &wal_ops, Some(data_store_dir))?;
        tx.commit()?;
        purge_plan.execute();
    }
    Ok(())
}

fn prepare_index_connection(
    cache_dir: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
) -> Result<(PathBuf, Connection)> {
    let index_db_path = cache_dir.join("index.db");
    let current_sealed_fp = OpLogManager::sealed_fingerprint(store_dir)?;
    let local_snap = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let index_state = inspect_existing_index_db(&index_db_path, INDEX_INSPECT_BUSY_TIMEOUT_MS)?;
    let (schema_valid, existing_fp) = match index_state {
        ExistingIndexState::Valid { sealed_fingerprint } => (true, sealed_fingerprint),
        ExistingIndexState::Missing | ExistingIndexState::RebuildNeeded => (false, None),
    };

    let fast_wal_only = schema_valid && existing_fp.as_deref() == Some(current_sealed_fp.as_str());
    let wipe_existing = !fast_wal_only && (!schema_valid || local_snap.is_some());
    if wipe_existing {
        let conn = rebuild_preserving_machine_local_state(
            cache_dir,
            &index_db_path,
            store_dir,
            data_store_dir,
            clock,
        )?;
        return Ok((index_db_path, conn));
    }

    let mut conn = Connection::open(&index_db_path).context("open cache/index.db")?;
    configure_and_init(&conn)?;

    if fast_wal_only {
        apply_fast_start_tail_in_conn(&mut conn, store_dir, data_store_dir, clock, local_snap.as_ref())?;
    } else {
        rebuild_conn_from_snapshot_or_oplog(
            &mut conn,
            store_dir,
            data_store_dir,
            Some(clock),
            ReplaySideEffects::ExecutePurges,
        )?;
    }
    persist_sealed_fingerprint(store_dir, &conn)?;
    Ok((index_db_path, conn))
}

struct PreparedDirs {
    store_dir: PathBuf,
    data_store_dir: PathBuf,
    cache_dir: PathBuf,
    data_cache_dir: PathBuf,
    run_dir: PathBuf,
}

fn prepare_layout_directories(layout: &StoreLayout) -> Result<PreparedDirs> {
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
    let run_dir = layout.run_dir.clone();
    ensure_store_dirs(&[
        &store_dir.join("ops"),
        &data_store_dir.join("blobs").join("transcripts"),
        &data_store_dir.join("tables"),
        &cache_dir.join("transcripts"),
        &cache_dir.join("thumbnails"),
        &data_cache_dir.join("hydrated"),
        &run_dir,
    ])?;
    Ok(PreparedDirs {
        store_dir,
        data_store_dir,
        cache_dir,
        data_cache_dir,
        run_dir,
    })
}

const STORAGE_WRITER_LOCK_FILE: &str = "store.writer.lock";

fn acquire_storage_writer_lock(memory_dir: &Path) -> Result<StorageWriterLock> {
    fs::create_dir_all(memory_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(memory_dir, fs::Permissions::from_mode(0o700));
    }
    let lock_path = memory_dir.join(STORAGE_WRITER_LOCK_FILE);
    let mut opts = fs::OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path).context("open storage writer lock")?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|err| {
        anyhow::anyhow!(
            "storage_writer_locked: physical storage directory '{}' is already open by another writer ({}): {}",
            memory_dir.display(),
            lock_path.display(),
            err
        )
    })?;
    Ok(StorageWriterLock { file })
}

/// Read-only generation & version preflight before opening mutating WAL/SQLite recovery paths.
/// Prevents incompatible legacy snapshots or WAL records from being mutated or truncated.
fn preflight_storage_versions(store_dir: &Path) -> Result<()> {
    let _ = SnapshotManager::load_latest_local_manifest(store_dir)?;
    OpLogManager::preflight_wal_readonly(store_dir)?;
    Ok(())
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        Self::open_with_layout(StoreLayout::single(home))
    }

    pub fn open_with_layout(layout: StoreLayout) -> Result<Self> {
        let storage_lock = acquire_storage_writer_lock(&layout.memory_dir)?;
        let PreparedDirs {
            store_dir,
            data_store_dir,
            cache_dir,
            data_cache_dir,
            run_dir,
        } = prepare_layout_directories(&layout)?;
        preflight_storage_versions(&store_dir)?;

        let config =
            Config::load_strict(&layout.global_home)?.effective_for_space(&layout.space_id);
        let security_bundle = super::security::LiveSecurityBundle::load_initial(
            &layout.global_home,
            &layout.space_id,
            layout.credentials_file.as_deref(),
            config.clone(),
        );
        let (replica, rotated) = load_or_init_replica(&layout.memory_dir, &config.device_label)?;
        let clock = HlcClock::new(replica.replica_id.clone());
        let oplog =
            OpLogManager::open_with_rotation(&store_dir, replica.replica_id.clone(), rotated)?;
        let (index_db_path, conn) =
            prepare_index_connection(&cache_dir, &store_dir, &data_store_dir, &clock)?;
        let initial_graph = MemoryGraph::build_from_db(&conn)?;
        let initial_redirects = crate::apply::load_resolved_scope_map(&conn)?;

        let store = Self {
            space_id: layout.space_id,
            global_home: layout.global_home,
            home: layout.memory_dir,
            data_dir: layout.data_dir,
            store_dir,
            data_store_dir,
            cache_dir,
            data_cache_dir,
            run_dir,
            index_db_path,
            config,
            security: ArcSwap::from_pointee(security_bundle),
            security_reload_lock: Mutex::new(()),
            replica: RwLock::new(replica),
            clock,
            writer: Mutex::new(WriteState {
                conn,
                oplog,
                wal_projection_dirty: false,
            }),
            graph: ArcSwap::from_pointee(initial_graph),
            graph_dirty: std::sync::atomic::AtomicBool::new(false),
            scope_redirects: ArcSwap::from_pointee(initial_redirects),
            in_flight_staged_snapshots: Arc::new(Mutex::new(HashSet::new())),
            metrics: StoreMetrics::default(),
            _storage_lock: storage_lock,
            _instance_lock: None,
        };
        Ok(store)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplaySideEffects {
    ExecutePurges,
    ReadOnly,
}

pub(super) fn rebuild_conn_from_snapshot_or_oplog(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock_opt: Option<&HlcClock>,
    side_effects: ReplaySideEffects,
) -> Result<(Option<SnapshotManifest>, usize, usize)> {
    if let Some(manifest) = SnapshotManager::load_latest_local_manifest(store_dir)? {
        if let (Some(c), Some(ref h)) = (clock_opt, &manifest.max_hlc) {
            c.observe(h);
        }
        let uncovered = OpLogManager::list_uncovered_segments_for_manifest(store_dir, &manifest)?;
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
        let mut purge_tail = if !tail_ops.is_empty() {
            apply_ops_batch_in_tx_with_store(&tx, &tail_ops, Some(data_store_dir))?
        } else {
            Default::default()
        };
        persist_snapshot_meta_in_tx(&tx, &manifest)?;
        record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        tx.commit()?;
        if side_effects == ReplaySideEffects::ExecutePurges {
            crate::apply::collect_purged_session_blobs_for_swap(
                None,
                conn,
                data_store_dir,
                &mut purge_tail,
            )?;
            purge_tail.execute();
        }
        return Ok((Some(manifest), uncovered.len(), tail_ops.len()));
    }

    let sealed_segs = OpLogManager::list_sealed_segments(store_dir)?;
    let seg_paths: Vec<PathBuf> = sealed_segs.iter().map(|s| s.path.clone()).collect();
    let mut all_ops = OpLogManager::read_segments(&seg_paths)?;
    all_ops.extend(OpLogManager::read_wal_only(store_dir)?);
    all_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let seg_count = seg_paths.len();
    if let Some(c) = clock_opt {
        for env in &all_ops {
            c.observe(&env.hlc);
        }
    }
    let tx = conn.transaction()?;
    let purge_all = if !all_ops.is_empty() {
        apply_ops_batch_in_tx_with_store(&tx, &all_ops, Some(data_store_dir))?
    } else {
        Default::default()
    };
    record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
    tx.commit()?;
    if side_effects == ReplaySideEffects::ExecutePurges {
        purge_all.execute();
    }
    Ok((None, seg_count, all_ops.len()))
}

pub(super) fn persist_sealed_fingerprint(store_dir: &Path, conn: &Connection) -> Result<()> {
    let fp = OpLogManager::sealed_fingerprint(store_dir)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('sealed_fingerprint', ?1)",
        [&fp])?;
    Ok(())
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

