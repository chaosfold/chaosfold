use super::*;
use super::commit::{list_unapplied_local_segments_in_conn, record_applied_segment_paths};
use super::open_recovery::{
    allocate_monotonic_quarantine_gen_id, build_validated_shadow, cleanup_abandoned_rebuild_shadows,
    cleanup_temp_db_files, collect_quarantine_generations_for_pruning, ensure_real_dir_if_exists,
    inspect_existing_index_state, inspect_index_owned, is_confirmed_sqlite_corruption,
    is_exact_rebuild_shadow_db_name, is_valid_quarantine_gen_name, remove_sqlite_sidecars_checked,
    sweep_quarantine_trash, symlink_is_regular_file_opt, symlink_regular_file_exists,
    InspectedIndex, QuarantineIntent, CORRUPT_DIR_NAME, INDEX_FILE_NAMES,
    QUARANTINE_COMPLETE_FILE, QUARANTINE_INTENT_FILE, QUARANTINE_TRASH_PREFIX,
    SQLITE_SIDECAR_SUFFIXES,
};
use super::shadow_db::{checkpoint_and_switch_to_delete_journal, persist_snapshot_meta_in_tx};
use crate::apply::PurgeFilePlan;
use std::collections::HashSet;

fn rename_db_file(src: &Path, dst: &Path, context_msg: &str) -> Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) => Err(anyhow!("{context_msg} ({} -> {}): {err}", src.display(), dst.display())),
    }
}

/// Atomically rename a quarantine generation into the non-recoverable `.trash-<ULID>` namespace and
/// sync its parent BEFORE recursive deletion so interrupted pruning can never resurrect an old
/// generation as an active recovery intent.
fn trash_quarantine_dir(corrupt_dir: &Path, dir_path: &Path) -> Result<()> {
    if !ensure_real_dir_if_exists(corrupt_dir, "cache/corrupt directory")? {
        return Ok(());
    }
    let trash_path = corrupt_dir.join(format!("{QUARANTINE_TRASH_PREFIX}{}", ulid::Ulid::new()));
    rename_db_file(dir_path, &trash_path, "move quarantine generation to trash")?;
    kernel_core::atomic_fs::sync_parent_dir(&trash_path)
        .context("sync cache/corrupt after moving quarantine generation to trash")?;
    let _ = fs::remove_dir_all(&trash_path);
    Ok(())
}

fn prune_completed_quarantines_safe(corrupt_dir: &Path) {
    for old_dir in collect_quarantine_generations_for_pruning(corrupt_dir) {
        let _ = trash_quarantine_dir(corrupt_dir, &old_dir);
    }
}

/// Move a regular SQLite file from live `cache/` into a quarantine generation without ever
/// overwriting an already-quarantined forensic file. If `dst` is already occupied by a regular
/// forensic file, preserves `src` alongside it under a unique `.recovered-<ULID>` forensic name;
/// fails closed on unexpected non-regular source or destination entries.
fn move_file_if_present_no_clobber(src: &Path, dst: &Path) -> Result<bool> {
    if !symlink_regular_file_exists(src)? {
        return Ok(false);
    }
    match fs::symlink_metadata(dst) {
        Ok(meta) if meta.file_type().is_file() => {
            let base = dst.file_name().and_then(|n| n.to_str()).unwrap_or("index.db");
            let conflict_dst = dst.with_file_name(format!("{base}.recovered-{}", ulid::Ulid::new()));
            rename_db_file(src, &conflict_dst, "preserve conflicting quarantine sidecar")?;
            Ok(true)
        }
        Ok(_) => Err(anyhow!(
            "unexpected non-regular entry in quarantine destination: {}",
            dst.display()
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            rename_db_file(src, dst, "move cache/index file to quarantine")?;
            Ok(true)
        }
        Err(err) => Err(anyhow!("stat quarantine target {}: {err}", dst.display())),
    }
}

fn open_published_index(index_db_path: &Path) -> Result<Connection> {
    let conn = Connection::open(index_db_path).context("reopen published cache/index.db")?;
    configure_and_init(&conn)?;
    Ok(conn)
}

fn collect_incomplete_quarantine_gens(corrupt_dir: &Path) -> Result<Vec<(PathBuf, String, bool)>> {
    let entries = fs::read_dir(corrupt_dir).context("read cache/corrupt directory")?;
    let mut pending = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if !is_valid_quarantine_gen_name(&name) || !kernel_core::atomic_fs::is_real_dir(&path) {
            continue;
        }
        if symlink_is_regular_file_opt(&path.join(QUARANTINE_COMPLETE_FILE))? {
            continue;
        }
        let gen_has_db = symlink_is_regular_file_opt(&path.join("index.db"))?;
        pending.push((path, name, gen_has_db));
    }
    // Process generations that already own `gen_dir/index.db` first (newest ULID first so leftover
    // live sidecars attach to the latest interrupted generation), then empty Stage-0/1 dirs.
    pending.sort_by(|a, b| {
        (!a.2).cmp(&(!b.2)).then_with(|| if a.2 { b.1.cmp(&a.1) } else { a.1.cmp(&b.1) })
    });
    Ok(pending)
}

fn resolve_verified_quarantine_staged_shadow(
    cache_dir: &Path,
    intent_path: &Path,
    gen_name: &str,
) -> Result<Option<PathBuf>> {
    let staged = symlink_is_regular_file_opt(intent_path)?
        .then(|| fs::read_to_string(intent_path).ok())
        .flatten()
        .and_then(|raw| serde_json::from_str::<QuarantineIntent>(&raw).ok())
        .filter(|intent| {
            intent.generation == gen_name
                && is_exact_rebuild_shadow_db_name(&intent.shadow_filename)
        })
        .map(|intent| cache_dir.join(intent.shadow_filename));
    if let Some(ref path) = staged {
        if symlink_is_regular_file_opt(path)? {
            let inspected = inspect_index_owned(path, INDEX_INSPECT_BUSY_TIMEOUT_MS).with_context(
                || format!("inspect quarantine staged shadow '{}'", path.display()),
            )?;
            if !matches!(inspected, InspectedIndex::Readable { .. }) {
                return Ok(None);
            }
        }
    }
    Ok(staged)
}

fn recover_single_quarantine_gen(
    cache_dir: &Path,
    corrupt_dir: &Path,
    gen_dir: &Path,
    gen_name: &str,
    gen_has_db: bool,
) -> Result<()> {
    let index_db = cache_dir.join("index.db");
    let intent_path = gen_dir.join(QUARANTINE_INTENT_FILE);
    let complete_path = gen_dir.join(QUARANTINE_COMPLETE_FILE);
    let live_has_db = symlink_regular_file_exists(&index_db)?;

    if !gen_has_db {
        return trash_quarantine_dir(corrupt_dir, gen_dir);
    }
    if live_has_db {
        let _ = inspect_index_owned(&index_db, INDEX_INSPECT_BUSY_TIMEOUT_MS)
            .context("inspect live index during quarantine recovery")?;
        kernel_core::atomic_fs::sync_parent_dir(&index_db)
            .context("sync cache dir after Stage-4 quarantine recovery")?;
        kernel_core::atomic_fs::atomic_write_bytes(&complete_path, b"ok\n")
            .context("finalize Stage-4 recovered quarantine generation")?;
        return Ok(());
    }

    let valid_staged = resolve_verified_quarantine_staged_shadow(cache_dir, &intent_path, gen_name)?;
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let fname = format!("index.db{suffix}");
        let _ = move_file_if_present_no_clobber(&cache_dir.join(&fname), &gen_dir.join(&fname))?;
    }
    kernel_core::atomic_fs::sync_parent_dir(&complete_path)
        .context("sync quarantine generation directory during recovery")?;
    kernel_core::atomic_fs::sync_parent_dir(&index_db)
        .context("sync cache dir after moving leftover sidecars during recovery")?;

    if let Some(staged) = valid_staged {
        if symlink_is_regular_file_opt(&staged)? {
            remove_sqlite_sidecars_checked(&index_db)?;
            rename_db_file(&staged, &index_db, "finish interrupted quarantine shadow publish")?;
            kernel_core::atomic_fs::sync_parent_dir(&index_db)
                .context("sync cache dir after quarantine recovery shadow publish")?;
        }
    }
    kernel_core::atomic_fs::atomic_write_bytes(&complete_path, b"ok\n")
        .context("finalize recovered quarantine generation")?;
    Ok(())
}

fn recover_incomplete_quarantines(cache_dir: &Path) -> Result<()> {
    let _ = ensure_real_dir_if_exists(cache_dir, "cache directory")?;
    let corrupt_dir = cache_dir.join(CORRUPT_DIR_NAME);
    if !ensure_real_dir_if_exists(&corrupt_dir, "cache/corrupt directory")? {
        return Ok(());
    }
    sweep_quarantine_trash(&corrupt_dir);
    let pending = collect_incomplete_quarantine_gens(&corrupt_dir)?;
    for (gen_dir, gen_name, gen_has_db) in pending {
        recover_single_quarantine_gen(cache_dir, &corrupt_dir, &gen_dir, &gen_name, gen_has_db)?;
    }
    prune_completed_quarantines_safe(&corrupt_dir);
    Ok(())
}

fn publish_shadow_index_file(
    rebuild_path: &Path,
    index_db_path: &Path,
    purge_plan: PurgeFilePlan,
    context_msg: &str,
) -> Result<Connection> {
    let publish_res = remove_sqlite_sidecars_checked(index_db_path)
        .and_then(|()| rename_db_file(rebuild_path, index_db_path, context_msg));
    if let Err(err) = publish_res {
        cleanup_temp_db_files(rebuild_path);
        return Err(err);
    }
    kernel_core::atomic_fs::sync_parent_dir(index_db_path)
        .context("sync cache dir after publishing cache/index.db")?;
    let conn = open_published_index(index_db_path)?;
    purge_plan.execute();
    Ok(conn)
}

fn publish_fresh_shadow_index(
    cache_dir: &Path,
    index_db_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
) -> Result<Connection> {
    let rebuild_path = cache_dir.join(format!("index.db.rebuild-{}", ulid::Ulid::new()));
    let purge_plan = match build_validated_shadow(&rebuild_path, store_dir, data_store_dir, clock, None) {
        Ok(plan) => plan,
        Err(err) => {
            cleanup_temp_db_files(&rebuild_path);
            return Err(anyhow::Error::new(err));
        }
    };
    publish_shadow_index_file(
        &rebuild_path,
        index_db_path,
        purge_plan,
        "publish fresh rebuilt cache/index.db",
    )
}

fn quarantine_corrupt_and_rebuild(
    cache_dir: &Path,
    index_db_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    evidence: &str,
) -> Result<Connection> {
    let shadow_filename = format!("index.db.rebuild-{}", ulid::Ulid::new());
    let rebuild_path = cache_dir.join(&shadow_filename);
    let purge_plan = match build_validated_shadow(&rebuild_path, store_dir, data_store_dir, clock, None) {
        Ok(plan) => plan,
        Err(err) => {
            cleanup_temp_db_files(&rebuild_path);
            return Err(anyhow::Error::new(err));
        }
    };
    let corrupt_dir = cache_dir.join(CORRUPT_DIR_NAME);
    let _ = ensure_real_dir_if_exists(cache_dir, "cache directory")?;
    let _ = ensure_real_dir_if_exists(&corrupt_dir, "cache/corrupt directory")?;
    let gen_id = allocate_monotonic_quarantine_gen_id(&corrupt_dir);
    let gen_dir = corrupt_dir.join(&gen_id);
    fs::create_dir_all(&gen_dir).context("create cache/corrupt generation directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&corrupt_dir, fs::Permissions::from_mode(0o700));
        let _ = fs::set_permissions(&gen_dir, fs::Permissions::from_mode(0o700));
    }
    kernel_core::atomic_fs::sync_parent_dir(&corrupt_dir)
        .context("sync cache dir after creating cache/corrupt")?;
    kernel_core::atomic_fs::sync_parent_dir(&gen_dir)
        .context("sync cache/corrupt after creating quarantine generation")?;
    let intent = QuarantineIntent {
        generation: gen_id,
        evidence: evidence.to_string(),
        shadow_filename,
    };
    kernel_core::atomic_fs::atomic_write_bytes(
        &gen_dir.join(QUARANTINE_INTENT_FILE),
        &serde_json::to_vec_pretty(&intent)?,
    )
    .context("write quarantine intent.json")?;
    for fname in INDEX_FILE_NAMES {
        let _ = move_file_if_present_no_clobber(&cache_dir.join(fname), &gen_dir.join(fname))?;
    }
    kernel_core::atomic_fs::sync_parent_dir(&gen_dir.join(QUARANTINE_INTENT_FILE))
        .context("sync quarantine generation directory")?;
    kernel_core::atomic_fs::sync_parent_dir(index_db_path)
        .context("sync cache dir after moving corrupt files to quarantine")?;
    remove_sqlite_sidecars_checked(index_db_path)?;
    rename_db_file(
        &rebuild_path,
        index_db_path,
        "publish replacement cache/index.db after corruption quarantine",
    )?;
    kernel_core::atomic_fs::sync_parent_dir(index_db_path)
        .context("sync cache dir after publishing replacement cache/index.db")?;
    kernel_core::atomic_fs::atomic_write_bytes(&gen_dir.join(QUARANTINE_COMPLETE_FILE), b"ok\n")
        .context("write quarantine complete.json")?;
    prune_completed_quarantines_safe(&corrupt_dir);
    tracing::warn!(
        quarantine_dir = %gen_dir.display(),
        evidence,
        "quarantined corrupt cache/index.db and published clean rebuild"
    );
    let conn = open_published_index(index_db_path)?;
    purge_plan.execute();
    Ok(conn)
}

/// Checkpoint a readable previous `index.db` into `DELETE` journal mode and close it cleanly.
fn finalize_and_close_source_conn(old_conn: Connection) -> Result<()> {
    let cp_res = checkpoint_and_switch_to_delete_journal(&old_conn, "previous index.db");
    let close_res = old_conn
        .close()
        .map_err(|(_, err)| anyhow::Error::new(err).context("close previous cache/index.db before swap"));
    cp_res.and(close_res)
}

fn rebuild_preserving_from_readable_conn(
    cache_dir: &Path,
    index_db_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    old_conn: Connection,
) -> Result<Connection> {
    let rebuild_path = cache_dir.join(format!("index.db.rebuild-{}", ulid::Ulid::new()));
    let prep_res: std::result::Result<PurgeFilePlan, (anyhow::Error, bool)> =
        match build_validated_shadow(&rebuild_path, store_dir, data_store_dir, clock, Some(&old_conn)) {
            Ok(plan) => match finalize_and_close_source_conn(old_conn) {
                Ok(()) => Ok(plan),
                Err(err) => {
                    let is_corrupt = error_chain_is_sqlite_corruption(&err);
                    Err((err, is_corrupt))
                }
            },
            Err(err) => {
                let is_corrupt = err.is_source_corruption();
                drop(old_conn);
                Err((anyhow::Error::new(err), is_corrupt))
            }
        };
    let purge_plan = match prep_res {
        Ok(plan) => plan,
        Err((err, true)) => {
            cleanup_temp_db_files(&rebuild_path);
            return quarantine_corrupt_and_rebuild(
                cache_dir,
                index_db_path,
                store_dir,
                data_store_dir,
                clock,
                &err.to_string(),
            );
        }
        Err((err, false)) => {
            cleanup_temp_db_files(&rebuild_path);
            return Err(err);
        }
    };
    publish_shadow_index_file(
        &rebuild_path,
        index_db_path,
        purge_plan,
        "rename rebuilt cache/index.db into place",
    )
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
    let unapplied = list_unapplied_local_segments_in_conn(conn, store_dir)?;
    let seg_paths: Vec<PathBuf> = unapplied.into_iter().map(|s| s.path).collect();
    let mut tail_ops = if seg_paths.is_empty() {
        Vec::new()
    } else {
        OpLogManager::read_segments(&seg_paths)?
    };
    tail_ops.extend(OpLogManager::read_wal_only(store_dir)?);
    if !tail_ops.is_empty() || !seg_paths.is_empty() {
        tail_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
        for env in &tail_ops {
            clock.observe(&env.hlc);
        }
        let tx = conn.transaction()?;
        let purge_plan = if tail_ops.is_empty() {
            PurgeFilePlan::default()
        } else {
            apply_ops_batch_in_tx_with_store(&tx, &tail_ops, Some(data_store_dir))?
        };
        if !seg_paths.is_empty() {
            record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        }
        tx.commit()?;
        purge_plan.execute();
    }
    Ok(())
}

fn error_chain_is_sqlite_corruption(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(is_confirmed_sqlite_corruption)
    })
}

fn finish_fast_start_warm_conn(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    local_snap: Option<&SnapshotManifest>,
) -> Result<PurgeFilePlan> {
    configure_and_init(conn)?;
    apply_fast_start_tail_in_conn(conn, store_dir, data_store_dir, clock, local_snap)?;
    persist_sealed_fingerprint(store_dir, conn)?;
    let mut pending_purges = PurgeFilePlan::default();
    crate::apply::collect_purged_session_blobs_for_swap(
        None,
        conn,
        data_store_dir,
        &mut pending_purges,
    )?;
    Ok(pending_purges)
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
    let expected_schema_ver = SQLITE_SCHEMA_VERSION.to_string();
    let expected_snap_id = local_snap.as_ref().map(|s| s.snapshot_id.as_str());

    let conn = match inspect_index_owned(&index_db_path, INDEX_INSPECT_BUSY_TIMEOUT_MS)? {
        InspectedIndex::Missing => {
            publish_fresh_shadow_index(cache_dir, &index_db_path, store_dir, data_store_dir, clock)?
        }
        InspectedIndex::Corrupt { evidence } => quarantine_corrupt_and_rebuild(
            cache_dir,
            &index_db_path,
            store_dir,
            data_store_dir,
            clock,
            &evidence,
        )?,
        InspectedIndex::Readable { mut conn, metadata } => {
            let fast_wal_only = metadata.schema_version.as_deref() == Some(expected_schema_ver.as_str())
                && metadata.sealed_fingerprint.as_deref() == Some(current_sealed_fp.as_str())
                && metadata.latest_snapshot_id.as_deref() == expected_snap_id;
            if fast_wal_only {
                match finish_fast_start_warm_conn(
                    &mut conn,
                    store_dir,
                    data_store_dir,
                    clock,
                    local_snap.as_ref(),
                ) {
                    Ok(pending_purges) => {
                        pending_purges.execute();
                        conn
                    }
                    Err(err) if error_chain_is_sqlite_corruption(&err) => {
                        let evidence = err.to_string();
                        drop(conn);
                        quarantine_corrupt_and_rebuild(
                            cache_dir,
                            &index_db_path,
                            store_dir,
                            data_store_dir,
                            clock,
                            &evidence,
                        )?
                    }
                    Err(err) => return Err(err),
                }
            } else {
                rebuild_preserving_from_readable_conn(
                    cache_dir,
                    &index_db_path,
                    store_dir,
                    data_store_dir,
                    clock,
                    conn,
                )?
            }
        }
    };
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

fn preflight_storage_versions(store_dir: &Path, cache_dir: &Path) -> Result<()> {
    let _ = SnapshotManager::load_latest_local_manifest(store_dir)?;
    OpLogManager::preflight_wal_readonly(store_dir)?;
    let index_db_path = cache_dir.join("index.db");
    let _ = inspect_index_owned(&index_db_path, INDEX_INSPECT_BUSY_TIMEOUT_MS)?;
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
        preflight_storage_versions(&store_dir, &cache_dir)?;
        super::staged_tails::cleanup_abandoned_bootstrap_dirs(&store_dir);
        recover_incomplete_quarantines(&cache_dir)?;
        cleanup_abandoned_rebuild_shadows(&cache_dir);

        let initial_stamps = super::security::SecurityFileStamps::capture(&layout.global_home, layout.credentials_file.as_deref());
        let config = Config::load_strict(&layout.global_home)?.effective_for_space(&layout.space_id);
        let security_bundle = super::security::LiveSecurityBundle::load_initial(
            &layout.global_home, &layout.space_id, layout.credentials_file.as_deref(), config.clone(), initial_stamps,
        );
        let (replica, rotated) = load_or_init_replica(&layout.memory_dir, &config.device_label)?;
        let clock = HlcClock::new(replica.replica_id.clone());
        let oplog = OpLogManager::open_with_rotation(&store_dir, replica.replica_id.clone(), rotated)?;
        let (index_db_path, conn) =
            prepare_index_connection(&cache_dir, &store_dir, &data_store_dir, &clock)?;
        let initial_graph = MemoryGraph::build_from_db(&conn)?;
        let initial_redirects = crate::apply::load_resolved_scope_map(&conn)?;
        let telemetry = crate::telemetry::db::TelemetryStore::new(cache_dir.join("telemetry.db"));

        let store = Self {
            gate: writer_gate::StoreGate::new(
                StoreShared {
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
                    graph: ArcSwap::from_pointee(initial_graph),
                    graph_dirty: std::sync::atomic::AtomicBool::new(false),
                    projection_dirty_for_reads: std::sync::atomic::AtomicBool::new(false),
                    transcript_remote_objects_gen: std::sync::atomic::AtomicU64::new(0),
                    scope_redirects: ArcSwap::from_pointee(initial_redirects),
                    swap_gate: Arc::new(read_gate::SwapDrainGate::new()),
                    in_flight_staged_snapshots: Arc::new(Mutex::new(HashSet::new())),
                    metrics: StoreMetrics::default(),
                    telemetry,
                },
                WriteState { conn, oplog, wal_projection_dirty: false },
            ),
            _storage_lock: storage_lock,
            _instance_lock: None,
        };
        Ok(store)
    }
}

/// Rebuild a SQLite projection connection from `Snapshot + Uncovered Tail` (or full OpLog + WAL),
/// returning any deferred filesystem `PurgeFilePlan` so callers execute destructive file purges
/// strictly AFTER durable SQLite publication succeeds (never inside an unpublished shadow build).
pub(super) fn rebuild_conn_from_snapshot_or_oplog(
    conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    clock_opt: Option<&HlcClock>,
) -> Result<(Option<SnapshotManifest>, usize, usize, PurgeFilePlan)> {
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
            PurgeFilePlan::default()
        };
        persist_snapshot_meta_in_tx(&tx, &manifest)?;
        record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
        tx.commit()?;
        crate::apply::collect_purged_session_blobs_for_swap(
            None,
            conn,
            data_store_dir,
            &mut purge_tail,
        )?;
        return Ok((Some(manifest), uncovered.len(), tail_ops.len(), purge_tail));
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
        PurgeFilePlan::default()
    };
    record_applied_segment_paths(&tx, store_dir, &seg_paths)?;
    tx.commit()?;
    Ok((None, seg_count, all_ops.len(), purge_all))
}

pub(super) fn persist_sealed_fingerprint(store_dir: &Path, conn: &Connection) -> Result<()> {
    let fp = OpLogManager::sealed_fingerprint(store_dir)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('sealed_fingerprint', ?1)",
        [&fp],
    )?;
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
    inspect_existing_index_state(db_path, busy_timeout_ms)
}
