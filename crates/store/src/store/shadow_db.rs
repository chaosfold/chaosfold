use super::*;
use std::collections::{HashMap, HashSet};
use super::commit::{
    read_applied_segments, record_applied_segment_keys, write_applied_segments,
};
use super::open::persist_sealed_fingerprint;
use super::staged_tails::{
    read_combined_segments, staged_refs_excluding_existing, StagedTailEntry,
};
use crate::frontier::FrontierState;

pub(super) fn copy_machine_local_tables_between_conns(
    src: &Connection,
    dst: &mut Connection,
) -> Result<Vec<String>> {
    super::open_recovery::copy_machine_local_tables_checked(src, dst).map_err(anyhow::Error::new)
}

pub(super) const DEFAULT_SWAP_DRAIN_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

pub(super) fn verify_wal_checkpoint_truncate(conn: &Connection, label: &str) -> Result<()> {
    let (busy, _log, _checkpointed): (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .with_context(|| format!("execute PRAGMA wal_checkpoint(TRUNCATE) on {label}"))?;
    if busy != 0 {
        return Err(anyhow!(
            "PRAGMA wal_checkpoint(TRUNCATE) on {label} reported busy={busy}; refusing to swap WAL state"
        ));
    }
    Ok(())
}

pub(super) fn checkpoint_and_switch_to_delete_journal(
    conn: &Connection,
    label: &str,
) -> Result<()> {
    verify_wal_checkpoint_truncate(conn, label)?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
        .with_context(|| format!("execute PRAGMA journal_mode = DELETE on {label}"))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(anyhow!(
            "PRAGMA journal_mode = DELETE on {label} returned '{mode}' instead of 'delete'"
        ));
    }
    Ok(())
}

fn copy_machine_local_tables(src: &Connection, shadow_path: &Path) -> Result<Vec<String>> {
    let mut dst = Connection::open(shadow_path).context("open shadow db for local table migration")?;
    configure_and_init(&dst)?;
    let obsolete_cache_paths = copy_machine_local_tables_between_conns(src, &mut dst)?;
    crate::apply::normalize_machine_local_tables_in_conn(&mut dst)?;
    checkpoint_and_switch_to_delete_journal(&dst, "shadow db after local table migration")?;
    Ok(obsolete_cache_paths)
}

pub(super) struct ShadowSwapTarget<'a> {
    pub store_dir: &'a Path,
    pub cache_dir: &'a Path,
    pub data_store_dir: &'a Path,
    pub index_db_path: &'a Path,
    pub shadow_path: &'a Path,
    pub prev_snapshot_id: Option<&'a str>,
    pub prune_covered_local: bool,
    pub protected_snapshot_ids: &'a HashSet<String>,
    pub swap_gate: &'a Arc<read_gate::SwapDrainGate>,
    pub drain_timeout: std::time::Duration,
    pub projection_dirty_for_reads: &'a std::sync::atomic::AtomicBool,
    pub transcript_remote_objects_gen: &'a std::sync::atomic::AtomicU64,
    pub tails_to_publish: &'a [&'a StagedTailEntry],
}

pub(super) struct ShadowCommitPayload {
    pub rebuilt_graph: MemoryGraph,
    pub purge_plan: crate::apply::PurgeFilePlan,
}

fn remove_shadow_db_files(shadow_path: Option<&Path>) {
    if let Some(sp) = shadow_path {
        let _ = fs::remove_file(sp);
        let _ = fs::remove_file(format!("{}-wal", sp.display()));
        let _ = fs::remove_file(format!("{}-shm", sp.display()));
    }
}

fn poison_swap_projection(
    ws: &mut WriteState,
    t: &ShadowSwapTarget<'_>,
    shadow_path: Option<&Path>,
    graph: &ArcSwap<MemoryGraph>,
    scope_redirects: &ArcSwap<BTreeMap<String, String>>,
) {
    remove_shadow_db_files(shadow_path);
    ws.wal_projection_dirty = true;
    t.projection_dirty_for_reads
        .store(true, std::sync::atomic::Ordering::SeqCst);
    t.transcript_remote_objects_gen
        .fetch_add(2, std::sync::atomic::Ordering::SeqCst);
    graph.store(Arc::new(MemoryGraph::default()));
    scope_redirects.store(Arc::new(BTreeMap::new()));
}

fn publish_staged_tails(store_dir: &Path, tails: &[&StagedTailEntry]) -> Result<()> {
    for entry in tails {
        entry.publish_to_ops(store_dir)?;
    }
    Ok(())
}

fn warn_post_swap_err(step: &str, err: anyhow::Error) {
    tracing::warn!(step, error = %err, "post-swap maintenance warning");
}

fn run_post_swap_maintenance(
    ws: &WriteState,
    t: &ShadowSwapTarget<'_>,
    manifest: &SnapshotManifest,
    purge_plan: crate::apply::PurgeFilePlan,
) {
    purge_plan.execute();
    if t.prune_covered_local {
        if let Err(err) = OpLogManager::prune_covered_segments_for_manifest(t.store_dir, manifest) {
            warn_post_swap_err("prune_covered_segments", err);
        }
        if let Err(err) = SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
            t.store_dir,
            &manifest.snapshot_id,
            t.protected_snapshot_ids,
        ) {
            warn_post_swap_err("gc_old_local_snapshots", err);
        }
    }
    if let Err(err) = persist_sealed_fingerprint(t.store_dir, &ws.conn) {
        warn_post_swap_err("persist_sealed_fingerprint", err);
    }
}

fn drain_and_prepare_shadow_swap(
    ws: &mut WriteState,
    t: &ShadowSwapTarget<'_>,
    manifest: &SnapshotManifest,
    graph: &ArcSwap<MemoryGraph>,
    scope_redirects: &ArcSwap<BTreeMap<String, String>>,
) -> Result<(read_gate::SwapWriteGuard, Vec<String>)> {
    let swap_guard = match t.swap_gate.acquire_swap(t.drain_timeout) {
        Ok(g) => g,
        Err(err) => {
            reconcile_failed_snapshot_activation(
                ws,
                t.projection_dirty_for_reads,
                t.store_dir,
                t.prev_snapshot_id,
                &manifest.snapshot_id,
                Some(t.shadow_path),
            );
            return Err(err);
        }
    };
    let obsolete_cache_paths = match copy_machine_local_tables(&ws.conn, t.shadow_path)
        .and_then(|obsolete| {
            verify_wal_checkpoint_truncate(&ws.conn, "live index.db")?;
            SnapshotManager::activate_local_snapshot(t.store_dir, &manifest.snapshot_id)?;
            Ok(obsolete)
        }) {
        Ok(obsolete) => obsolete,
        Err(err) => {
            reconcile_failed_snapshot_activation(
                ws,
                t.projection_dirty_for_reads,
                t.store_dir,
                t.prev_snapshot_id,
                &manifest.snapshot_id,
                Some(t.shadow_path),
            );
            return Err(err);
        }
    };
    if !t.tails_to_publish.is_empty() {
        if let Err(err) = publish_staged_tails(t.store_dir, t.tails_to_publish) {
            // Point of no return: `latest.json` is activated and tail publication began.
            // Never revert `latest.json` behind partially published tails; fail closed for
            // forward recovery on next `Store::open`.
            poison_swap_projection(ws, t, Some(t.shadow_path), graph, scope_redirects);
            return Err(err);
        }
    }
    Ok((swap_guard, obsolete_cache_paths))
}

fn handle_posix_rename_failure(
    ws: &mut WriteState,
    t: &ShadowSwapTarget<'_>,
    manifest_id: &str,
    forward_only: bool,
    graph: &ArcSwap<MemoryGraph>,
    scope_redirects: &ArcSwap<BTreeMap<String, String>>,
) {
    if forward_only {
        poison_swap_projection(ws, t, Some(t.shadow_path), graph, scope_redirects);
    } else {
        reconcile_failed_snapshot_activation(
            ws,
            t.projection_dirty_for_reads,
            t.store_dir,
            t.prev_snapshot_id,
            manifest_id,
            Some(t.shadow_path),
        );
    }
}

pub(super) fn activate_and_swap_shadow_db(
    ws: &mut WriteState,
    t: &ShadowSwapTarget<'_>,
    manifest: &SnapshotManifest,
    mut payload: ShadowCommitPayload,
    graph: &ArcSwap<MemoryGraph>,
    scope_redirects: &ArcSwap<BTreeMap<String, String>>,
) -> Result<()> {
    let (swap_guard, obsolete_cache_paths) =
        drain_and_prepare_shadow_swap(ws, t, manifest, graph, scope_redirects)?;
    super::open_recovery::append_safe_hydrated_cache_purge_paths(
        &t.data_store_dir.join("cache").join("hydrated"),
        obsolete_cache_paths,
        &mut payload.purge_plan,
    );
    let forward_only = !t.tails_to_publish.is_empty();
    let _remote_gen_guard = RemoteObjectsGenGuard::arm(t.transcript_remote_objects_gen);
    #[cfg(windows)]
    {
        ws.wal_projection_dirty = true;
        let placeholder = Connection::open_in_memory()
            .inspect_err(|_| poison_swap_projection(ws, t, Some(t.shadow_path), graph, scope_redirects))?;
        drop(std::mem::replace(&mut ws.conn, placeholder));
        if let Err(err) = fs::rename(t.shadow_path, t.index_db_path) {
            let reverted = !forward_only
                && reconcile_failed_snapshot_activation(
                    ws, t.projection_dirty_for_reads, t.store_dir, t.prev_snapshot_id,
                    &manifest.snapshot_id, Some(t.shadow_path),
                );
            let restored = reverted
                && Connection::open(t.index_db_path).ok().is_some_and(|reopened| {
                    let ok = configure_and_init(&reopened).is_ok();
                    if ok { ws.conn = reopened; ws.wal_projection_dirty = false; }
                    ok
                });
            if !restored {
                poison_swap_projection(ws, t, Some(t.shadow_path), graph, scope_redirects);
            }
            return Err(err).context("rename shadow restore db into index.db");
        }
    }
    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(t.shadow_path, t.index_db_path) {
            handle_posix_rename_failure(
                ws, t, &manifest.snapshot_id, forward_only, graph, scope_redirects,
            );
            return Err(err).context("rename shadow restore db into index.db");
        }
        let _ = kernel_core::atomic_fs::sync_parent_dir(t.index_db_path);
        ws.wal_projection_dirty = true;
        let placeholder = match Connection::open_in_memory() {
            Ok(c) => c,
            Err(e) => { poison_swap_projection(ws, t, None, graph, scope_redirects); return Err(e.into()); }
        };
        drop(std::mem::replace(&mut ws.conn, placeholder));
    }
    let _ = fs::remove_file(t.cache_dir.join("index.db-wal"));
    let _ = fs::remove_file(t.cache_dir.join("index.db-shm"));
    let (new_conn, resolved_scopes) = match Connection::open(t.index_db_path)
        .context("reopen swapped index.db")
        .and_then(|conn| {
            configure_and_init(&conn)?;
            let scopes = crate::apply::load_resolved_scope_map(&conn)?;
            Ok((conn, scopes))
        }) {
        Ok(v) => v,
        Err(err) => { poison_swap_projection(ws, t, None, graph, scope_redirects); return Err(err); }
    };
    ws.conn = new_conn;
    ws.wal_projection_dirty = false;
    t.projection_dirty_for_reads.store(false, std::sync::atomic::Ordering::Release);
    graph.store(Arc::new(payload.rebuilt_graph));
    scope_redirects.store(Arc::new(resolved_scopes));
    drop(_remote_gen_guard);
    drop(swap_guard);
    run_post_swap_maintenance(ws, t, manifest, payload.purge_plan);
    Ok(())
}

struct MergeTailPlan {
    merged_frontier: BTreeMap<String, u64>,
    merged_segment_names: BTreeSet<String>,
    contiguous_seg_count: usize,
    contiguous_ops: Vec<OpEnvelope>,
    deferred_keys: Vec<String>,
    deferred_ops: Vec<OpEnvelope>,
    wal_ops: Vec<OpEnvelope>,
    tails_to_publish_indices: Vec<usize>,
}

fn segment_keys_from_refs(segs: &[crate::oplog::LocalSegmentRef]) -> BTreeSet<String> {
    segs.iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect()
}

fn list_uncovered_merge_segments(
    store_dir: &Path,
    local_manifest: &SnapshotManifest,
    remote_manifest: Option<&SnapshotManifest>,
    staged_tails: &[StagedTailEntry],
) -> Result<(Vec<crate::oplog::LocalSegmentRef>, HashMap<(String, String), usize>)> {
    let on_disk = OpLogManager::list_sealed_segments(store_dir)?;
    let staged_refs = staged_refs_excluding_existing(store_dir, &on_disk, staged_tails);
    let mut staged_idx_by_key = HashMap::with_capacity(staged_refs.len());
    let mut out = Vec::new();
    let is_uncovered = |seg: &crate::oplog::LocalSegmentRef| {
        let cov_local = FrontierState::is_segment_covered_by_manifest(
            local_manifest,
            &seg.replica_id,
            &seg.filename,
        );
        let cov_remote = remote_manifest.is_some_and(|rm| {
            FrontierState::is_segment_covered_by_manifest(rm, &seg.replica_id, &seg.filename)
        });
        !cov_local && !cov_remote
    };
    for seg in on_disk {
        if is_uncovered(&seg) {
            out.push(seg);
        }
    }
    for (seg, idx) in staged_refs {
        if is_uncovered(&seg) {
            staged_idx_by_key.insert((seg.replica_id.clone(), seg.filename.clone()), idx);
            out.push(seg);
        }
    }
    Ok((out, staged_idx_by_key))
}

fn collect_merge_tail_ops(
    store_dir: &Path,
    clock: &HlcClock,
    local_manifest: &SnapshotManifest,
    remote_manifest: Option<&SnapshotManifest>,
    staged_tails: &[StagedTailEntry],
) -> Result<MergeTailPlan> {
    let (base_frontier, local_claimed_seqs, needs_gap_heal) =
        FrontierState::prepare_shadow_merge_base(local_manifest, remote_manifest)?;
    for h in local_manifest
        .max_hlc
        .iter()
        .chain(remote_manifest.and_then(|m| m.max_hlc.as_ref()).into_iter())
    {
        clock.observe(h);
    }
    let (uncovered, staged_idx_by_key) =
        list_uncovered_merge_segments(store_dir, local_manifest, remote_manifest, staged_tails)?;
    let (merged_frontier, contiguous_segs, deferred_segs) =
        crate::frontier::partition_contiguous_tail_segments_with_manifest_seqs(
            &base_frontier,
            &local_claimed_seqs,
            uncovered,
        );
    if needs_gap_heal {
        FrontierState::ensure_gap_heal_complete(local_manifest, &merged_frontier)?;
    }
    let contiguous_keys = segment_keys_from_refs(&contiguous_segs);
    let merged_segment_names = FrontierState::collect_covered_segment_names(
        Some(local_manifest),
        remote_manifest,
        &contiguous_keys,
        &merged_frontier,
    );
    let mut contiguous_ops = read_combined_segments(&contiguous_segs, staged_tails)?;
    contiguous_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let mut deferred_ops = read_combined_segments(&deferred_segs, staged_tails)?;
    deferred_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    let wal_ops = OpLogManager::read_wal_only(store_dir)?;
    for env in contiguous_ops
        .iter()
        .chain(deferred_ops.iter())
        .chain(wal_ops.iter())
    {
        clock.observe(&env.hlc);
    }
    let deferred_keys: Vec<String> = deferred_segs
        .iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect();
    let tails_to_publish_indices: Vec<usize> = deferred_segs
        .iter()
        .filter_map(|s| {
            staged_idx_by_key
                .get(&(s.replica_id.clone(), s.filename.clone()))
                .copied()
        })
        .collect();
    Ok(MergeTailPlan {
        merged_frontier,
        merged_segment_names,
        contiguous_seg_count: contiguous_segs.len(),
        contiguous_ops,
        deferred_keys,
        deferred_ops,
        wal_ops,
        tails_to_publish_indices,
    })
}

pub(super) struct ShadowMergeOutput {
    pub(super) merged_manifest: SnapshotManifest,
    pub(super) rows_loaded: usize,
    pub(super) seg_count: usize,
    pub(super) tail_ops_applied: usize,
    pub(super) rebuilt_graph: MemoryGraph,
    pub(super) purge_plan: crate::apply::PurgeFilePlan,
    pub(super) tails_to_publish_indices: Vec<usize>,
}

pub(super) struct ShadowRestoreOutput {
    pub(super) rows_loaded: usize,
    pub(super) tail_segments_replayed: usize,
    pub(super) tail_ops_applied: usize,
    pub(super) rebuilt_graph: MemoryGraph,
    pub(super) purge_plan: crate::apply::PurgeFilePlan,
    pub(super) tails_to_publish_indices: Vec<usize>,
}

pub(super) struct ShadowMergeInput<'a> {
    pub(super) local_manifest: &'a SnapshotManifest,
    pub(super) remote_manifest: Option<&'a SnapshotManifest>,
}

fn apply_shadow_merge_tx(
    shadow_conn: &mut Connection,
    store_dir: &Path,
    data_store_dir: &Path,
    input: &ShadowMergeInput<'_>,
    plan: &MergeTailPlan,
    budget: kernel_core::limits::PersistenceBudget,
) -> Result<(SnapshotManifest, usize, crate::apply::PurgeFilePlan)> {
    let tx = shadow_conn.transaction()?;
    let local_rows = SnapshotManager::restore_snapshot_in_tx(
        &tx,
        store_dir,
        Some(data_store_dir),
        input.local_manifest,
    )?;
    let remote_rows = match input.remote_manifest {
        Some(rm) => SnapshotManager::merge_snapshot_in_tx(&tx, store_dir, Some(data_store_dir), rm)?,
        None => 0,
    };
    let mut purge_plan =
        apply_ops_batch_in_tx_with_store(&tx, &plan.contiguous_ops, Some(data_store_dir))?;
    let db_max_hlc = SnapshotManager::query_max_applied_hlc(&tx)?;
    let max_hlc = [
        input.local_manifest.max_hlc.clone(),
        input.remote_manifest.and_then(|rm| rm.max_hlc.clone()),
        db_max_hlc,
    ]
    .into_iter()
    .flatten()
    .max();
    let merged = SnapshotManager::write_staged_local_snapshot_with_budget(
        &tx,
        store_dir,
        plan.merged_frontier.clone(),
        plan.merged_segment_names.clone(),
        max_hlc,
        budget.target_snapshot_raw_bytes,
        budget.max_snapshot_compressed_bytes,
    )?;
    let purge_def =
        apply_ops_batch_in_tx_with_store(&tx, &plan.deferred_ops, Some(data_store_dir))?;
    purge_plan.extend(purge_def);
    let purge_wal =
        apply_ops_batch_in_tx_with_store(&tx, &plan.wal_ops, Some(data_store_dir))?;
    purge_plan.extend(purge_wal);
    persist_snapshot_meta_in_tx(&tx, &merged)?;
    if !plan.deferred_keys.is_empty() {
        record_applied_segment_keys(&tx, &plan.deferred_keys)?;
    }
    tx.commit()?;
    Ok((merged, local_rows + remote_rows, purge_plan))
}

pub(super) fn build_shadow_merge_db(
    prev_conn: &Connection,
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    input: &ShadowMergeInput<'_>,
    staged_tails: &[StagedTailEntry],
    budget: kernel_core::limits::PersistenceBudget,
) -> Result<ShadowMergeOutput> {
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow merge db")?;
    configure_and_init(&shadow_conn)?;
    let plan = collect_merge_tail_ops(
        store_dir,
        clock,
        input.local_manifest,
        input.remote_manifest,
        staged_tails,
    )?;
    let (merged_manifest, rows_loaded, mut purge_plan) = apply_shadow_merge_tx(
        &mut shadow_conn,
        store_dir,
        data_store_dir,
        input,
        &plan,
        budget,
    )?;

    crate::apply::collect_purged_session_blobs_for_swap(
        Some(prev_conn),
        &shadow_conn,
        data_store_dir,
        &mut purge_plan,
    )?;
    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    checkpoint_and_switch_to_delete_journal(&shadow_conn, "shadow merge db")?;
    drop(shadow_conn);
    Ok(ShadowMergeOutput {
        merged_manifest,
        rows_loaded,
        seg_count: plan.contiguous_seg_count + plan.deferred_keys.len(),
        tail_ops_applied: purge_plan.ops_newly_applied,
        rebuilt_graph,
        purge_plan,
        tails_to_publish_indices: plan.tails_to_publish_indices,
    })
}

pub(super) fn build_shadow_restore_db(
    prev_conn: &Connection,
    shadow_path: &Path,
    store_dir: &Path,
    data_store_dir: &Path,
    clock: &HlcClock,
    manifest: &SnapshotManifest,
    staged_tails: &[StagedTailEntry],
) -> Result<ShadowRestoreOutput> {
    FrontierState::ensure_manifest_consistent(manifest)?;
    let mut shadow_conn = Connection::open(shadow_path).context("open shadow restore db")?;
    configure_and_init(&shadow_conn)?;

    if let Some(ref h) = manifest.max_hlc {
        clock.observe(h);
    }
    let on_disk_all = OpLogManager::list_sealed_segments(store_dir)?;
    let staged_refs = staged_refs_excluding_existing(store_dir, &on_disk_all, staged_tails);
    let mut uncovered: Vec<LocalSegmentRef> = on_disk_all
        .into_iter()
        .filter(|s| {
            !FrontierState::is_segment_covered_by_manifest(manifest, &s.replica_id, &s.filename)
        })
        .collect();
    let mut tails_to_publish_indices = Vec::new();
    for (seg, idx) in staged_refs {
        if !FrontierState::is_segment_covered_by_manifest(manifest, &seg.replica_id, &seg.filename)
        {
            tails_to_publish_indices.push(idx);
            uncovered.push(seg);
        }
    }
    let applied_keys: Vec<String> = uncovered
        .iter()
        .map(|s| format!("{}/{}", s.replica_id, s.filename))
        .collect();
    let mut tail_ops = read_combined_segments(&uncovered, staged_tails)?;
    tail_ops.extend(OpLogManager::read_wal_only(store_dir)?);
    tail_ops.sort_by(|a, b| (&a.hlc, &a.op_id).cmp(&(&b.hlc, &b.op_id)));
    for env in &tail_ops {
        clock.observe(&env.hlc);
    }

    let (rows_loaded, mut purge_plan) = {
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
        record_applied_segment_keys(&tx, &applied_keys)?;
        tx.commit()?;
        (rows, purge_tail)
    };

    crate::apply::collect_purged_session_blobs_for_swap(
        Some(prev_conn),
        &shadow_conn,
        data_store_dir,
        &mut purge_plan,
    )?;
    let rebuilt_graph = MemoryGraph::build_from_db(&shadow_conn)?;
    checkpoint_and_switch_to_delete_journal(&shadow_conn, "shadow restore db")?;
    drop(shadow_conn);
    Ok(ShadowRestoreOutput {
        rows_loaded,
        tail_segments_replayed: uncovered.len(),
        tail_ops_applied: purge_plan.ops_newly_applied,
        rebuilt_graph,
        purge_plan,
        tails_to_publish_indices,
    })
}

pub(super) fn cleanup_failed_restore_stage(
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

fn rollback_snapshot_pointer(store_dir: &Path, prev_snapshot_id: Option<&str>) -> Result<()> {
    match prev_snapshot_id {
        Some(prev) => SnapshotManager::activate_local_snapshot(store_dir, prev),
        None => {
            let ptr = SnapshotManager::latest_pointer_path(store_dir);
            match fs::remove_file(&ptr) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            kernel_core::atomic_fs::sync_parent_dir(&ptr)?;
            Ok(())
        }
    }
}

/// Centralized post-failure reconciliation for snapshot pointer activation/swap (`P1-01`).
/// Verifies the actual on-disk `latest.json` pointer, attempts durable rollback to `prev_snapshot_id`
/// if it drifted, and poisons `ws.wal_projection_dirty = true` whenever the prior pointer
/// cannot be durably confirmed (preserving `staged_snapshot_id` on disk if `latest.json` references it).
/// Returns `true` iff `latest.json` is durably confirmed back at `prev_snapshot_id`.
pub(super) fn reconcile_failed_snapshot_activation(
    ws: &mut WriteState,
    projection_dirty_for_reads: &std::sync::atomic::AtomicBool,
    store_dir: &Path,
    prev_snapshot_id: Option<&str>,
    staged_snapshot_id: &str,
    shadow_path: Option<&Path>,
) -> bool {
    remove_shadow_db_files(shadow_path);
    let pointer_matches_prev = |cur: Result<Option<String>>| {
        cur.ok().is_some_and(|opt| opt.as_deref() == prev_snapshot_id)
    };
    let cur_before = SnapshotManager::latest_pointer_snapshot_id(store_dir);
    let reverted = if pointer_matches_prev(cur_before) {
        true
    } else {
        rollback_snapshot_pointer(store_dir, prev_snapshot_id).is_ok()
            && pointer_matches_prev(SnapshotManager::latest_pointer_snapshot_id(store_dir))
    };
    if reverted {
        if prev_snapshot_id != Some(staged_snapshot_id) {
            SnapshotManager::remove_staged_manifest(store_dir, staged_snapshot_id);
        }
    } else {
        ws.wal_projection_dirty = true;
        projection_dirty_for_reads.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    reverted
}

pub(super) struct CompactionInputs {
    pub verified_frontier: BTreeMap<String, u64>,
    pub covered_segment_names: BTreeSet<String>,
    pub max_hlc: Option<kernel_core::hlc::Hlc>,
}

pub(super) fn compute_frontier_state_in_conn(
    conn: &Connection,
    store_dir: &Path,
) -> Result<FrontierState> {
    let local_snap = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let applied_keys = read_applied_segments(conn)?.unwrap_or_default();
    let on_disk = OpLogManager::list_sealed_segments(store_dir)?;
    let retention = SnapshotManager::compute_retention_summary(conn)?;
    Ok(FrontierState::compute(
        local_snap.as_ref(),
        &applied_keys,
        &on_disk,
        retention,
    ))
}

pub(super) fn compute_compaction_inputs(
    conn: &Connection,
    store_dir: &Path,
) -> Result<CompactionInputs> {
    let prev_manifest = SnapshotManager::load_latest_local_manifest(store_dir)?;
    let applied_keys = read_applied_segments(conn)?.unwrap_or_default();
    let on_disk = OpLogManager::list_sealed_segments(store_dir)?;
    let retention = SnapshotManager::compute_retention_summary(conn)?;
    let frontier = FrontierState::compute(prev_manifest.as_ref(), &applied_keys, &on_disk, retention);
    frontier.check_compaction_allowed()?;
    let covered_segment_names = FrontierState::collect_covered_segment_names(
        prev_manifest.as_ref(),
        None,
        &applied_keys,
        &frontier.verified_contiguous,
    );
    let prev_max_hlc = prev_manifest.and_then(|m| m.max_hlc);
    let db_max_hlc = SnapshotManager::query_max_applied_hlc(conn)?;
    let max_hlc = match (prev_max_hlc, db_max_hlc) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    Ok(CompactionInputs {
        verified_frontier: frontier.verified_contiguous,
        covered_segment_names,
        max_hlc,
    })
}

pub(super) fn persist_snapshot_meta_in_tx(
    tx: &rusqlite::Transaction<'_>,
    manifest: &SnapshotManifest,
) -> Result<()> {
    let frontier_json = FrontierState::serialize_manifest_frontier_json(manifest)?;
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
                !FrontierState::is_segment_covered_by_manifest(manifest, rep, fname)
            })
        })
        .collect();
    write_applied_segments(tx, &remaining)?;
    Ok(())
}

pub(super) fn finalize_local_snapshot_commit(
    store_dir: &Path,
    conn: &Connection,
    graph: &ArcSwap<MemoryGraph>,
    manifest: &SnapshotManifest,
    expired_rows_pruned: usize,
    prune_local_segments: bool,
    protected_snapshot_ids: &HashSet<String>,
) -> Result<LocalCompactReport> {
    if expired_rows_pruned > 0 {
        let rebuilt = MemoryGraph::build_from_db(conn)?;
        graph.store(Arc::new(rebuilt));
    }

    let mut warnings = Vec::new();
    let (covered_segments_pruned, old_snapshots_pruned) = if prune_local_segments {
        let (segs, seg_warns) =
            OpLogManager::prune_covered_segments_for_manifest(store_dir, manifest)?;
        let (snaps, snap_warns) = SnapshotManager::gc_old_local_snapshots_protecting_with_warnings(
            store_dir,
            &manifest.snapshot_id,
            protected_snapshot_ids,
        )?;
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
        covered_replicas: FrontierState::manifest_covered_replica_count(manifest),
        covered_segments_pruned,
        old_snapshots_pruned,
        expired_rows_pruned,
        warnings,
    })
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
                            causality: None,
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
                        OpPayload::MemoryUpsert {
                            id: format!("mem_{}", ulid::Ulid::new()),
                            key: "test.child".into(),
                            name: "test.child".into(),
                            title: "Golden Child".into(),
                            layer: "detailed".into(),
                            status: "active".into(),
                            is_init: false,
                            freshness_profile: "conceptual".into(),
                            description: "Target child node for LoadNext edge".into(),
                            body: "Child memory body.".into(),
                            base_op_id: String::new(),
                            causality: None,
                            pattern_key: String::new(),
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
        let bad_shadow = store.shared().cache_dir.join("shadow-is-a-dir");
        fs::create_dir_all(&bad_shadow).unwrap();

        let empty_protected = HashSet::new();
        let err = store.with_writer(
            (&bad_shadow, &prev_id, &empty_protected, &next_manifest),
            |shared, ws, (bad_shadow, prev_id, empty_protected, next_manifest)| {
                activate_and_swap_shadow_db(
                    ws,
                    &ShadowSwapTarget {
                        store_dir: &shared.store_dir,
                        cache_dir: &shared.cache_dir,
                        data_store_dir: &shared.data_store_dir,
                        index_db_path: &shared.index_db_path,
                        shadow_path: bad_shadow,
                        prev_snapshot_id: Some(prev_id.as_str()),
                        prune_covered_local: false,
                        protected_snapshot_ids: empty_protected,
                        swap_gate: &shared.swap_gate,
                        drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                        projection_dirty_for_reads: &shared.projection_dirty_for_reads,
                        transcript_remote_objects_gen: &shared.transcript_remote_objects_gen,
                        tails_to_publish: &[],
                    },
                    next_manifest,
                    ShadowCommitPayload {
                        rebuilt_graph: MemoryGraph::default(),
                        purge_plan: Default::default(),
                    },
                    &shared.graph,
                    &shared.scope_redirects,
                )
            },
        );
        assert!(err.is_err());

        // `latest.json` MUST still point to `prev_id` and the failed staged manifest must be cleaned up!
        assert_eq!(
            store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            prev_id
        );
        assert!(!staged_manifest_path.exists());
    }

    #[test]
    fn p1_01_reconcile_failed_snapshot_activation_rolls_back_or_poisons_projection() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Case 1: pointer moved to staged snapshot on disk -> rollback restores prev_id & removes staged
        let mut staged = prev.clone();
        staged.snapshot_id = "snap-20260115000001-drifted".into();
        let staged_path = SnapshotManager::manifest_path(store.store_dir(), &staged.snapshot_id);
        crate::replica::atomic_write_json(&staged_path, &staged).unwrap();
        SnapshotManager::activate_local_snapshot(store.store_dir(), &staged.snapshot_id).unwrap();
        store.with_writer((&prev_id, &staged.snapshot_id), |shared, ws, (prev_id, staged_id)| {
            let reverted = reconcile_failed_snapshot_activation(
                ws,
                &shared.projection_dirty_for_reads,
                &shared.store_dir,
                Some(prev_id.as_str()),
                staged_id,
                None,
            );
            assert!(reverted);
            assert!(!ws.wal_projection_dirty);
        });
        assert_eq!(
            SnapshotManager::latest_pointer_snapshot_id(store.store_dir()).unwrap().as_deref(),
            Some(prev_id.as_str())
        );
        assert!(!staged_path.exists());

        // Case 2: pointer moved to staged snapshot AND rollback to prev_id cannot succeed
        // (e.g., prev manifest missing) -> MUST poison `wal_projection_dirty = true` and keep staged manifest!
        let mut staged2 = prev.clone();
        staged2.snapshot_id = "snap-20260115000002-poison".into();
        let staged2_path = SnapshotManager::manifest_path(store.store_dir(), &staged2.snapshot_id);
        crate::replica::atomic_write_json(&staged2_path, &staged2).unwrap();
        SnapshotManager::activate_local_snapshot(store.store_dir(), &staged2.snapshot_id).unwrap();
        store.with_writer(&staged2.snapshot_id, |shared, ws, staged2_id| {
            let reverted = reconcile_failed_snapshot_activation(
                ws,
                &shared.projection_dirty_for_reads,
                &shared.store_dir,
                Some("snap-missing-prev"),
                staged2_id,
                None,
            );
            assert!(!reverted);
            assert!(ws.wal_projection_dirty);
        });
        assert!(staged2_path.exists(), "must preserve active staged manifest when rollback fails");
    }

    #[test]
    fn s2_01_swap_drain_timeout_aborts_before_activating_snapshot_and_busy_checkpoint_fails_closed() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Prepare a valid staged snapshot + shadow DB
        let mut next_manifest = prev.clone();
        next_manifest.snapshot_id = "snap-20260115000003-timeout".into();
        let staged_manifest_path =
            SnapshotManager::manifest_path(store.store_dir(), &next_manifest.snapshot_id);
        crate::replica::atomic_write_json(&staged_manifest_path, &next_manifest).unwrap();
        let shadow_path = store.shared().cache_dir.join("index.db.timeout-shadow");
        {
            let sc = Connection::open(&shadow_path).unwrap();
            configure_and_init(&sc).unwrap();
            checkpoint_and_switch_to_delete_journal(&sc, "test shadow").unwrap();
        }

        // Hold an active read connection so `acquire_swap` hits bounded drain timeout
        let held_reader = store.open_read_conn().unwrap();
        let empty_protected = HashSet::new();
        let err = store
            .with_writer(
                (&shadow_path, &prev_id, &empty_protected, &next_manifest),
                |shared, ws, (shadow_path, prev_id, empty_protected, next_manifest)| {
                    activate_and_swap_shadow_db(
                        ws,
                        &ShadowSwapTarget {
                            store_dir: &shared.store_dir,
                            cache_dir: &shared.cache_dir,
                            data_store_dir: &shared.data_store_dir,
                            index_db_path: &shared.index_db_path,
                            shadow_path,
                            prev_snapshot_id: Some(prev_id.as_str()),
                            prune_covered_local: false,
                            protected_snapshot_ids: empty_protected,
                            swap_gate: &shared.swap_gate,
                            drain_timeout: std::time::Duration::from_millis(30),
                            projection_dirty_for_reads: &shared.projection_dirty_for_reads,
                            transcript_remote_objects_gen: &shared.transcript_remote_objects_gen,
                            tails_to_publish: &[],
                        },
                        next_manifest,
                        ShadowCommitPayload {
                            rebuilt_graph: MemoryGraph::default(),
                            purge_plan: Default::default(),
                        },
                        &shared.graph,
                        &shared.scope_redirects,
                    )
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(
            store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            prev_id,
            "drain timeout MUST abort before touching latest.json"
        );
        assert!(!staged_manifest_path.exists());
        assert!(!shadow_path.exists());
        drop(held_reader);

        // Read paths previously using nested connections must execute without self-deadlock
        assert!(store.diff_control_plane_with(&store, false).unwrap().is_empty());
        assert!(store
            .daily_rollup("2026-01-15", "2026-01-15", 0, &ScopeFilter::All, true)
            .is_ok());
        assert!(store
            .daily_detail("2026-01-15", "2026-01-15", 0, &ScopeFilter::All, true)
            .is_ok());
        assert!(store.get_cwd_hint_workstream("/workspace/demo-lab").unwrap().is_none());

        // Explicit PRAGMA status verification rejects busy WAL checkpoint
        let wal_db = dir.path().join("busy_wal.db");
        let writer = Connection::open(&wal_db).unwrap();
        configure_and_init(&writer).unwrap();
        writer
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        writer
            .execute("INSERT INTO meta_state(key, value) VALUES ('k1', 'v1')", [])
            .unwrap();
        let reader = Connection::open(&wal_db).unwrap();
        reader.execute_batch("BEGIN DEFERRED;").unwrap();
        let _: i64 = reader
            .query_row("SELECT COUNT(*) FROM meta_state", [], |r| r.get(0))
            .unwrap();
        writer
            .execute("INSERT INTO meta_state(key, value) VALUES ('k2', 'v2')", [])
            .unwrap();
        let busy_err = verify_wal_checkpoint_truncate(&writer, "busy test db").unwrap_err();
        assert!(busy_err.to_string().contains("busy="));
        let mode_err = checkpoint_and_switch_to_delete_journal(&writer, "busy test db").unwrap_err();
        assert!(mode_err.to_string().contains("busy="));
        reader.execute_batch("ROLLBACK;").unwrap();
        drop(reader);
        checkpoint_and_switch_to_delete_journal(&writer, "quiesced test db").unwrap();
    }

    #[test]
    fn h1_seam_01_forward_only_swap_failures_poison_reads_and_recover_forward() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::TimelineAppend {
                    id: "tml_fwd_1".into(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "note".into(),
                    summary: "base timeline".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: serde_json::json!({}),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let (prev, _) = store.compact_local(30, false).unwrap();
        let prev_id = prev.snapshot_id.clone();

        // Exercise checked scope resolution & graph clean path first
        assert_eq!(store.try_resolve_canonical_scope("personal").unwrap(), "personal");
        assert!(matches!(
            store.try_resolve_scope_filter(ScopeFilter::All).unwrap(),
            ScopeFilter::All
        ));
        assert!(store.try_graph().is_ok());
        store.shared().graph_dirty.store(true, std::sync::atomic::Ordering::Release);
        assert!(store.try_graph().is_ok());

        // Helper to prepare a valid shadow DB + staged manifest
        let make_stage = |id: &str| {
            let mut m = prev.clone();
            m.snapshot_id = id.to_string();
            let mp = SnapshotManager::manifest_path(store.store_dir(), &m.snapshot_id);
            crate::replica::atomic_write_json(&mp, &m).unwrap();
            let sp = store.shared().cache_dir.join(format!("shadow-{id}.db"));
            let sc = Connection::open(&sp).unwrap();
            configure_and_init(&sc).unwrap();
            checkpoint_and_switch_to_delete_journal(&sc, "stage shadow").unwrap();
            (m, sp)
        };

        // Case 1: reversible (no tails_to_publish) POSIX rename failure (`EISDIR`) rolls back `latest.json`!
        let (m_rev, sp_rev) = make_stage("snap-20260115000010-rev-rename");
        let dir_target = store.shared().cache_dir.join("eisdir-target");
        fs::create_dir_all(&dir_target).unwrap();
        let empty_protected = HashSet::new();
        let err_rev = store.with_writer(
            (&sp_rev, &dir_target, &prev_id, &empty_protected, &m_rev),
            |shared, ws, (sp, target, prev_id, prot, m)| {
                activate_and_swap_shadow_db(
                    ws,
                    &ShadowSwapTarget {
                        store_dir: &shared.store_dir,
                        cache_dir: &shared.cache_dir,
                        data_store_dir: &shared.data_store_dir,
                        index_db_path: target,
                        shadow_path: sp,
                        prev_snapshot_id: Some(prev_id.as_str()),
                        prune_covered_local: false,
                        protected_snapshot_ids: prot,
                        swap_gate: &shared.swap_gate,
                        drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                        projection_dirty_for_reads: &shared.projection_dirty_for_reads,
                        transcript_remote_objects_gen: &shared.transcript_remote_objects_gen,
                        tails_to_publish: &[],
                    },
                    m,
                    ShadowCommitPayload {
                        rebuilt_graph: MemoryGraph::default(),
                        purge_plan: Default::default(),
                    },
                    &shared.graph,
                    &shared.scope_redirects,
                )
            },
        );
        assert!(err_rev.is_err());
        assert_eq!(
            SnapshotManager::latest_pointer_snapshot_id(store.store_dir()).unwrap().as_deref(),
            Some(prev_id.as_str())
        );
        #[cfg(not(windows))]
        assert!(!store.is_projection_dirty());

        // Case 2: forward-only (`tails_to_publish` non-empty) tail publish failure keeps NEW `latest.json`
        // and poisons all read entry points until Store::open recovers forward!
        let (m_pub, sp_pub) = make_stage("snap-20260115000011-fwd-pub");
        let blocker_file = store.store_dir().join("ops").join("rep_blocked");
        fs::create_dir_all(store.store_dir().join("ops")).unwrap();
        fs::write(&blocker_file, b"not-a-dir").unwrap();
        let mut bad_bag = crate::store::StagedTailBag::new(store.store_dir().to_path_buf());
        bad_bag
            .push("rep_blocked".into(), "00000001.seg.zst".into(), b"dummy".to_vec())
            .unwrap();
        let tail_refs: Vec<&StagedTailEntry> = bad_bag.entries().iter().collect();
        let err_pub = store.with_writer(
            (&sp_pub, &prev_id, &empty_protected, &m_pub, &tail_refs),
            |shared, ws, (sp, prev_id, prot, m, tails)| {
                activate_and_swap_shadow_db(
                    ws,
                    &ShadowSwapTarget {
                        store_dir: &shared.store_dir,
                        cache_dir: &shared.cache_dir,
                        data_store_dir: &shared.data_store_dir,
                        index_db_path: &shared.index_db_path,
                        shadow_path: sp,
                        prev_snapshot_id: Some(prev_id.as_str()),
                        prune_covered_local: false,
                        protected_snapshot_ids: prot,
                        swap_gate: &shared.swap_gate,
                        drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                        projection_dirty_for_reads: &shared.projection_dirty_for_reads,
                        transcript_remote_objects_gen: &shared.transcript_remote_objects_gen,
                        tails_to_publish: tails,
                    },
                    m,
                    ShadowCommitPayload {
                        rebuilt_graph: MemoryGraph::default(),
                        purge_plan: Default::default(),
                    },
                    &shared.graph,
                    &shared.scope_redirects,
                )
            },
        );
        assert!(err_pub.is_err());
        assert_eq!(
            SnapshotManager::latest_pointer_snapshot_id(store.store_dir()).unwrap().as_deref(),
            Some("snap-20260115000011-fwd-pub"),
            "forward-only failure MUST NOT revert latest.json"
        );
        assert!(store.is_projection_dirty());
        assert!(store.list_remote_objects_for_destinations_with_gen(&[]).is_err());
        assert!(store.open_read_conn().is_err());
        assert!(store.try_graph().is_err());
        assert!(store.try_resolve_canonical_scope("personal").is_err());
        assert!(store.try_resolve_scope_filter(ScopeFilter::All).is_err());
        assert!(store.graph().init_keys.is_empty());

        // Case 3: forward-only POSIX rename failure (`EISDIR`) also calls handle_posix_rename_failure(true)
        let _ = fs::remove_file(&blocker_file);
        let (m_ren, sp_ren) = make_stage("snap-20260115000012-fwd-rename");
        store.with_writer(
            (&sp_ren, &dir_target, &m_ren, &tail_refs),
            |shared, ws, (sp, target, m, tails)| {
                handle_posix_rename_failure(
                    ws,
                    &ShadowSwapTarget {
                        store_dir: &shared.store_dir,
                        cache_dir: &shared.cache_dir,
                        data_store_dir: &shared.data_store_dir,
                        index_db_path: target,
                        shadow_path: sp,
                        prev_snapshot_id: Some("snap-20260115000011-fwd-pub"),
                        prune_covered_local: false,
                        protected_snapshot_ids: &HashSet::new(),
                        swap_gate: &shared.swap_gate,
                        drain_timeout: DEFAULT_SWAP_DRAIN_TIMEOUT,
                        projection_dirty_for_reads: &shared.projection_dirty_for_reads,
                        transcript_remote_objects_gen: &shared.transcript_remote_objects_gen,
                        tails_to_publish: tails,
                    },
                    &m.snapshot_id,
                    true,
                    &shared.graph,
                    &shared.scope_redirects,
                );
            },
        );
        warn_post_swap_err("test_warning", anyhow::anyhow!("non-fatal post-swap warning"));
        assert!(store.is_projection_dirty());
        drop(store);

        // Reopen recovers forward cleanly from latest.json
        let recovered = Store::open(dir.path()).unwrap();
        assert!(!recovered.is_projection_dirty());
        assert!(recovered.doctor_verify().unwrap().ok);
    }

    #[test]
    fn h1_checked_reads_never_return_ok_empty_under_concurrent_projection_poisoning() {
        use std::sync::{Arc, Barrier};

        for _ in 0..32 {
            let dir = tempdir().unwrap();
            let store = Arc::new(Store::open(dir.path()).unwrap());
            store
                .commit_ops(
                    ActorRef::default(),
                    None,
                    vec![
                        OpPayload::MemoryUpsert {
                            id: new_ulid(),
                            key: "race.init".into(),
                            name: "race-init".into(),
                            title: "Race Init".into(),
                            layer: "abstract".into(),
                            status: "active".into(),
                            is_init: true,
                            freshness_profile: "conceptual".into(),
                            description: "desc".into(),
                            body: "body".into(),
                            base_op_id: String::new(),
                            causality: None,
                            pattern_key: String::new(),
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
                        OpPayload::ScopeMerged {
                            from_scope: "project:old-alias".into(),
                            to_scope: "project:demo-lab".into(),
                            timestamp: now_utc_rfc3339(),
                        },
                    ],
                )
                .unwrap();

            assert_eq!(store.try_graph().unwrap().init_keys.len(), 1);
            assert_eq!(
                store.try_resolve_canonical_scope("project:old-alias").unwrap(),
                "project:demo-lab"
            );

            let barrier = Arc::new(Barrier::new(3));
            let s_r1 = Arc::clone(&store);
            let b_r1 = Arc::clone(&barrier);
            let t_graph = std::thread::spawn(move || {
                b_r1.wait();
                for _ in 0..200 {
                    if let Ok(g) = s_r1.try_graph() {
                        assert!(
                            !g.init_keys.is_empty(),
                            "try_graph returned Ok(empty) during concurrent poison!"
                        );
                    }
                }
            });

            let s_r2 = Arc::clone(&store);
            let b_r2 = Arc::clone(&barrier);
            let t_scope = std::thread::spawn(move || {
                b_r2.wait();
                for _ in 0..200 {
                    if let Ok(canon) = s_r2.try_resolve_canonical_scope("project:old-alias") {
                        assert_eq!(
                            canon, "project:demo-lab",
                            "try_resolve_canonical_scope returned Ok(unresolved) during concurrent poison!"
                        );
                    }
                }
            });

            barrier.wait();
            store.with_writer((), |shared, ws, ()| shared.mark_projection_dirty(ws));
            t_graph.join().unwrap();
            t_scope.join().unwrap();
        }
    }
}
